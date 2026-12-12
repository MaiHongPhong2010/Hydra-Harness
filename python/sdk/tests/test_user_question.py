from __future__ import annotations

import json
import sys
import threading
import time
from pathlib import Path

import pytest
from pydantic import BaseModel

from hydra_harness import (
    HarnessClient, HarnessConfig, HydraHarness, UserQuestionAnswer,
    UserQuestionAnswerItem, UserQuestionRequest,
)


class Reply(BaseModel):
    answers: list[dict] = []
    value: str | None = None


QUESTION = {"requestId": "question-1", "sessionId": "main", "questions": [{
    "id": "plan-review", "question": "Approve this plan?", "options": [{"label": "Approve"}, {"label": "Revise"}],
    "intent": {"approve": "Approve"}, "detail": "# Proposed plan",
}]}


def runtime(tmp_path: Path, handler=None, *, high_level=False):
    script = tmp_path / "question_runtime.py"
    dump = tmp_path / "question-wire.jsonl"
    script.write_text("""
import json, os, sys
answers = []
query = None
question = json.loads(os.environ['QUESTION'])
def send(value):
    print(json.dumps({'jsonrpc': '2.0', **value}), flush=True)
def ask(params, rpc_id='ask-rpc-1'):
    send({'id': rpc_id, 'method': params.get('method', 'user-question/ask'), 'params': params.get('payload', question)})
def event(kind, data):
    send({'method': 'session.event', 'params': {'sessionId': 'main', 'event': {'type': kind, 'data': data}}})
for line in sys.stdin:
    msg = json.loads(line)
    with open(os.environ['WIRE_DUMP'], 'a') as out:
        out.write(json.dumps(msg) + '\\n')
    method = msg.get('method')
    params = msg.get('params') or {}
    if method == 'initialize':
        send({'id': msg['id'], 'result': {'capabilities': {'sessionQuery': True}}})
    elif method == 'session/query':
        query = 'command-1'
        event('command/run', {'commandId': query, 'name': 'plan'})
        event('command/done', {'commandId': query, 'kind': 'success', 'text': 'Plan mode on.'})
        send({'id': msg['id'], 'result': {'kind': 'command', 'execution': {'commandId': query, 'result': {'kind': 'success', 'text': 'Plan mode on.'}}}})
        ask({})
    elif method in ('ask', 'duplicate', 'ask-no-reply'):
        ask(params, 'ask-rpc-2' if method == 'duplicate' else 'ask-rpc-1')
        if method != 'ask-no-reply':
            send({'id': msg['id'], 'result': {}})
    elif method == 'exit':
        send({'id': msg['id'], 'result': {}})
        break
    elif method == 'ping':
        send({'id': msg['id'], 'result': {'value': 'reader-alive'}})
    elif method == 'cancel':
        send({'method': 'user-question.cancelled', 'params': {'requestId': params.get('requestId', 'question-1'), 'sessionId': params.get('sessionId', 'main')}})
        send({'id': msg['id'], 'result': {}})
    elif method == 'inspect':
        send({'id': msg['id'], 'result': {'answers': answers}})
    elif method == 'shutdown':
        send({'id': msg['id'], 'result': {}})
        break
    elif method is None and msg.get('id') in ('ask-rpc-1', 'ask-rpc-2'):
        answers.append(msg)
        if query is not None:
            event('assistant/message', {'message': {'content': [{'type': 'text', 'text': 'Interactive plan approved.'}]}})
            event('turn/end', {'reason': {'kind': 'completed'}})
            send({'method': 'session.query.completed', 'params': {'sessionId': 'main', 'commandId': query, 'finalResponse': 'Interactive plan approved.', 'finishReason': 'completed'}})
""".strip(), encoding="utf-8")
    options = dict(
        cwd=str(tmp_path), launch_args_override=(sys.executable, str(script)),
        env={"QUESTION": json.dumps(QUESTION), "WIRE_DUMP": str(dump)},
        on_user_question=handler, request_timeout_seconds=10,
    )
    return (HydraHarness(**options) if high_level else HarnessClient(HarnessConfig(**options))), dump


def initialize(client: HarnessClient):
    client.start()
    return client.initialize(cwd=".")


def wire(path: Path) -> list[dict]:
    return [json.loads(line) for line in path.read_text().splitlines()]


def answers(client: HarnessClient, count=1) -> list[dict]:
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        values = client.request("inspect", {}, response_model=Reply).answers
        if len(values) >= count:
            return values
        time.sleep(0.01)
    raise AssertionError("question response did not reach the runtime")


def test_interactive_query_keeps_reader_free_for_reentrant_rpc_and_merges_capabilities(tmp_path: Path) -> None:
    observed = []

    def handler(request: UserQuestionRequest, cancelled: threading.Event):
        assert threading.current_thread() is not harness.client._reader_thread
        assert not cancelled.is_set()
        observed.append(request.model_dump(by_alias=True, exclude_none=True))
        assert harness.client.request("ping", {}, response_model=Reply).value == "reader-alive"
        return UserQuestionAnswer(answers=[UserQuestionAnswerItem(id=request.questions[0]["id"], selected=["Approve"])])

    harness, dump = runtime(tmp_path, handler, high_level=True)
    with harness:
        result = harness.run("/plan Review this plan", session_id="main")
    assert result.final_response == "Interactive plan approved."
    assert result.finish_reason == "completed"
    assert observed == [QUESTION]
    messages = wire(dump)
    assert messages[0]["params"]["capabilities"] == {"sessionQuery": True, "userQuestions": True}
    response = next(message for message in messages if message.get("id") == "ask-rpc-1")
    assert response["result"] == {"answers": [{"id": "plan-review", "selected": ["Approve"]}]}


@pytest.mark.parametrize("handler", [None, lambda *_args: {"cancelled": True}])
def test_only_question_callback_opts_in_and_generic_requests_still_queue(tmp_path: Path, handler) -> None:
    client, dump = runtime(tmp_path, handler)
    with client:
        client.initialize(cwd=".")
        method = "approval/request" if handler is not None else "user-question/ask"
        client.request("ask", {"method": method}, response_model=Reply)
        incoming = client.next_request()
        assert incoming.method == method
        assert incoming.payload == QUESTION
        client.respond(incoming.id, {"cancelled": True})
        assert answers(client)[0]["result"] == {"cancelled": True}
    capabilities = wire(dump)[0]["params"].get("capabilities")
    assert capabilities == ({"userQuestions": True} if handler is not None else None)


@pytest.mark.parametrize("result", [
    {"cancelled": True},
    {"answers": [{"id": "plan-review", "selected": [], "custom": "Revise the rollback."}]},
])
def test_callback_returns_cancellation_or_custom_answer(tmp_path: Path, result: dict) -> None:
    client, _ = runtime(tmp_path, lambda *_args: result)
    with client:
        client.initialize(cwd=".")
        client.request("ask", {}, response_model=Reply)
        assert answers(client)[0]["result"] == result


def test_callback_errors_are_jsonrpc_errors_without_stopping_the_reader(tmp_path: Path) -> None:
    def handler(*_args):
        raise RuntimeError("question UI failed")

    client, _ = runtime(tmp_path, handler)
    with client:
        client.initialize(cwd=".")
        client.request("ask", {}, response_model=Reply)
        assert answers(client)[0]["error"] == {"code": -32603, "message": "question UI failed"}
        assert client.request("ping", {}, response_model=Reply).value == "reader-alive"


@pytest.mark.parametrize("payload", [
    {**QUESTION, "requestId": 7}, {**QUESTION, "questions": []},
    {**QUESTION, "questions": [{"id": 7, "question": "Invalid ID"}]},
])
def test_malformed_incoming_questions_refuse_without_calling_callback(tmp_path: Path, payload: dict) -> None:
    called = threading.Event()
    client, _ = runtime(tmp_path, lambda *_args: called.set())
    with client:
        client.initialize(cwd=".")
        client.request("ask", {"payload": payload}, response_model=Reply)
        assert answers(client)[0]["error"]["code"] == -32602
        assert not called.is_set()


def test_cancellation_matches_session_and_request_and_suppresses_late_answer(tmp_path: Path) -> None:
    started = threading.Event()
    cancelled_events = []

    def handler(_request, cancelled):
        cancelled_events.append(cancelled)
        started.set()
        assert cancelled.wait(5)
        return {"answers": [{"id": "plan-review", "selected": ["Approve"]}]}

    client, dump = runtime(tmp_path, handler)
    with client:
        client.initialize(cwd=".")
        client.request("ask", {}, response_model=Reply)
        assert started.wait(3)
        for params in [{"sessionId": "other"}, {"requestId": "other"}]:
            client.request("cancel", params, response_model=Reply)
            assert not cancelled_events[0].is_set()
        client.request("cancel", {}, response_model=Reply)
        assert cancelled_events[0].is_set()
    assert not any(message.get("id") == "ask-rpc-1" for message in wire(dump))


def test_duplicate_question_identity_does_not_replace_the_running_callback(tmp_path: Path) -> None:
    started = threading.Event()
    calls = []

    def handler(request, cancelled):
        calls.append(request.request_id)
        started.set()
        assert cancelled.wait(5)
        return {"cancelled": True}

    client, _ = runtime(tmp_path, handler)
    with client:
        client.initialize(cwd=".")
        client.request("ask", {}, response_model=Reply)
        assert started.wait(3)
        client.request("duplicate", {}, response_model=Reply)
        reply = answers(client)[0]
        assert reply["id"] == "ask-rpc-2"
        assert reply["error"]["code"] == -32602
        assert calls == ["question-1"]
        client.request("cancel", {}, response_model=Reply)


def test_close_and_restart_cannot_send_old_callback_results_or_remove_new_request(tmp_path: Path) -> None:
    old_started, new_started = threading.Event(), threading.Event()
    release_old, old_returned = threading.Event(), threading.Event()
    old_cancelled, new_cancelled = [], []

    def handler(_request, cancelled):
        if not old_started.is_set():
            old_cancelled.append(cancelled)
            old_started.set()
            assert release_old.wait(5)
            old_returned.set()
            return {"answers": [{"id": "plan-review", "selected": ["Approve"], "custom": "STALE"}]}
        new_cancelled.append(cancelled)
        new_started.set()
        assert cancelled.wait(5)
        return {"cancelled": True}

    client, dump = runtime(tmp_path, handler)
    initialize(client)
    client.request("ask", {}, response_model=Reply)
    assert old_started.wait(3)
    with client._lock:
        old_thread = client._question_tasks["question-1"][2]
    client.close()
    assert old_cancelled[0].is_set()
    try:
        initialize(client)
        client.request("ask", {}, response_model=Reply)
        assert new_started.wait(3)
        release_old.set()
        assert old_returned.wait(3)
        old_thread.join(timeout=3)
        assert not old_thread.is_alive()
        client.request("cancel", {}, response_model=Reply)
        assert new_cancelled[0].is_set()
    finally:
        release_old.set()
        client.close()
    assert not any(message.get("id") == "ask-rpc-1" for message in wire(dump))


def test_callback_can_close_its_client_without_joining_itself(tmp_path: Path) -> None:
    closed = threading.Event()

    def handler(_request, _cancelled):
        client.close()
        closed.set()
        return {"cancelled": True}

    client, dump = runtime(tmp_path, handler)
    initialize(client)
    try:
        client.request("ask", {}, response_model=Reply)
        assert closed.wait(3)
        assert client._proc is None
    finally:
        client.close()
    assert not any(message.get("id") == "ask-rpc-1" for message in wire(dump))


def test_runtime_eof_cancels_a_running_question(tmp_path: Path) -> None:
    started = threading.Event()
    released = threading.Event()

    def handler(_request, cancelled):
        started.set()
        assert cancelled.wait(5)
        released.set()
        return {"cancelled": True}

    client, _ = runtime(tmp_path, handler)
    initialize(client)
    try:
        client.request("ask", {}, response_model=Reply)
        assert started.wait(3)
        client.request("exit", {}, response_model=Reply)
        assert released.wait(3)
    finally:
        client.close()


def test_request_timeout_still_closes_and_cancels_its_question_worker(tmp_path: Path) -> None:
    cancelled_events = []

    def handler(_request, cancelled):
        cancelled_events.append(cancelled)
        assert cancelled.wait(5)
        return {"cancelled": True}

    client, dump = runtime(tmp_path, handler)
    with client:
        client.initialize(cwd=".")
        with pytest.raises(TimeoutError, match="ask-no-reply timed out"):
            client.request("ask-no-reply", {}, response_model=Reply, timeout_seconds=0.1)
    assert len(cancelled_events) == 1
    assert cancelled_events[0].is_set()
    assert not any(message.get("id") == "ask-rpc-1" for message in wire(dump))
