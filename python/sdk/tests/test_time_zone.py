from __future__ import annotations

from contextlib import contextmanager
from types import SimpleNamespace

import pytest

from hydra_harness import HarnessClient, HydraHarness, Notification


@pytest.mark.parametrize("time_zone", [None, "UTC", "US/Eastern"])
def test_prompt_preserves_optional_wire_zone(monkeypatch, time_zone: str | None) -> None:
    client = HarnessClient()
    requests = []

    def request(method, payload, **_kwargs):
        requests.append((method, payload))
        return SimpleNamespace(messageId="queued-message")

    monkeypatch.setattr(client, "request", request)
    content = [{"type": "text", "text": "Review tomorrow"}]
    assert client.session_prompt("session-1", content, time_zone=time_zone) == "queued-message"
    expected = {"sessionId": "session-1", "contentBlocks": content}
    if time_zone is not None:
        expected["timeZone"] = time_zone
    assert requests == [("session/prompt", expected)]


def test_high_level_run_forwards_zone_and_keeps_receipt_to_idle(monkeypatch) -> None:
    harness = HydraHarness()
    monkeypatch.setattr(harness, "start", lambda: None)
    requests = []

    def request(method, payload, **_kwargs):
        requests.append((method, payload))
        return SimpleNamespace(messageId="queued-message")

    frames = iter([
        Notification("session.event", {"sessionId": "session-1", "event": {
            "type": "agent/inbox/spliced", "data": {"inserted": [{"id": "queued-message"}]},
        }}),
        Notification("session.status", {"sessionId": "session-1", "status": "idle"}),
    ])

    @contextmanager
    def subscription(_session_id):
        yield SimpleNamespace(next=lambda: next(frames))

    monkeypatch.setattr(harness.client, "request", request)
    monkeypatch.setattr(harness.client, "subscribe_session_notifications", subscription)
    result = harness.run("Review tomorrow", session_id="session-1", time_zone="Asia/Tokyo")
    assert requests == [("session/prompt", {
        "sessionId": "session-1", "contentBlocks": [{"type": "text", "text": "Review tomorrow"}],
        "timeZone": "Asia/Tokyo",
    })]
    assert result.session_id == "session-1"
    assert len(result.notifications) == 2
