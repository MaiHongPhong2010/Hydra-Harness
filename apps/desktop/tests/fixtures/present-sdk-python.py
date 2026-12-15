"""Drive the native JSON-RPC runtime through the Python SDK source."""

import json
from pathlib import Path
import sys
from threading import Event

from hydra_harness import (HydraHarness, HydraHarnessConfig, UserQuestionAnswer,
                           UserQuestionAnswerItem, UserQuestionRequest)


config = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
questions = []


def answer_question(request: UserQuestionRequest, cancelled: Event):
    assert isinstance(cancelled, Event) and not cancelled.is_set()
    assert request.session_id == config["sessionId"] and len(request.questions) == 1
    question = request.questions[0]
    assert question["intent"]["kind"] == "plan-review"
    decision = config["questionDecisions"][len(questions)]
    assert decision in ("approve", "reject")
    selected = question["intent"]["approve"] if decision == "approve" else next(
        option["label"] for option in question["options"] if option["label"] != question["intent"]["approve"])
    answer = UserQuestionAnswer(answers=[UserQuestionAnswerItem(
        id=question["id"], selected=[selected] if decision == "approve" else [],
        custom=config["questionFeedback"] if decision == "reject" else None)])
    questions.append({"request": request.model_dump(by_alias=True, exclude_none=True),
                      "answer": answer.model_dump(by_alias=True, exclude_none=True), "aborted": cancelled.is_set()})
    return answer


with HydraHarness(HydraHarnessConfig(
    launch_args_override=tuple([config["launchCommand"], *config["launchArgs"]])
    if "launchCommand" in config else (config["host"], "jsonrpc"),
    cwd=config["workspace"],
    env=config["runtimeEnv"],
    request_timeout_seconds=30,
    on_user_question=answer_question if "questionDecisions" in config else None,
)) as harness:
    def run(input):
        result = harness.run(input, session_id=config["sessionId"], time_zone="UTC")
        value = {
            "sessionId": result.session_id,
            "finalResponse": result.final_response,
            "events": result.events,
            "notifications": [
                {"method": notification.method, "params": notification.payload}
                for notification in result.notifications
            ],
        }
        if "runs" in config:
            value["finishReason"] = result.finish_reason
        return value

    output = {"runs": [run(input) for input in config["runs"]]} if "runs" in config else run(
        config.get("input", config.get("prompt", "Declare report.txt as the final deliverable.")))
    if "questionDecisions" in config:
        output["questions"] = questions
    Path(config["output"]).write_text(json.dumps(output, indent=2) + "\n", encoding="utf-8")
