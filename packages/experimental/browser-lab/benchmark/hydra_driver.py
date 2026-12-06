"""Run one benchmark episode through Hydra's Desktop Host RPC and count logged usage."""

import json
import time
from urllib.parse import urlsplit
from urllib.request import Request, urlopen
from uuid import uuid4


class Hydra:
    def __init__(self, origin):
        url = urlsplit(origin)
        if url.scheme != "http" or url.hostname != "127.0.0.1" or not url.port or url.path not in ("", "/") or url.query or url.fragment or url.username:
            raise ValueError("Expected the benchmark's loopback Hydra Host")
        self.origin = f"http://127.0.0.1:{url.port}"

    def call(self, method, **payload):
        rpc_id = str(uuid4())
        request = Request(f"{self.origin}/api/{method}", method="POST",
                          headers={"Content-Type": "application/json", "Origin": self.origin},
                          data=json.dumps({"type": "client-request", "rpcId": rpc_id, "method": method,
                                           "payload": payload}).encode())
        with urlopen(request, timeout=8) as response:
            result = json.load(response)
        if result.get("rpcId") != rpc_id or not result.get("result", {}).get("ok"):
            raise RuntimeError(f"Hydra RPC failed: {method}: {result.get('result', {}).get('error')}")
        return result["result"]["value"]

    def load_events(self, method, **fields):
        events = []
        while True:
            page = self.call(method, **fields, maxMessages=100)
            batch = [item["event"] for item in page["events"]]
            events[0:0] = batch
            if not page["hasMore"]:
                return events
            if not batch:
                raise RuntimeError("Hydra returned an empty history page with retained events")
            fields = {**fields, "beforeSeq": batch[0]["seq"]}


def count_usage(events):
    messages = [event["data"] for event in events if event["type"] == "assistant/message"]
    total = 0
    for message in messages:
        usage = message.get("usage", {})
        parts = (usage.get("inputTokens"), usage.get("cacheReadTokens", 0), usage.get("cacheWriteTokens", 0))
        if not all(type(value) is int and value >= 0 for value in parts):
            return None
        total += sum(parts)
    return total


def drive(origin, goal, variant, model, cwd, budget=174, session_id=None):
    api = Hydra(origin)
    provider, model_id = model.split(":", maxsplit=1)
    session = session_id or api.call("session.create", cwd=str(cwd))["sessionId"]
    selected = api.call("session.selectModel", sessionId=session, provider=provider, model=model_id)["selected"]
    offset = len(api.load_events("session.history", sessionId=session)) if session_id else 0
    prior_children = {child["id"] for child in api.call("subagent.list", parentSessionId=session)["entries"]} if session_id else set()
    instructions = ("Use the desktop browser tools on the open fixture tab." if variant == "electron"
                    else "Delegate the entire rendered browser task with browser_task on the open fixture tab.")
    deadline = time.monotonic() + budget
    api.call("session.prompt", sessionId=session, mode="queue", content=[{"type": "text", "text": f"{instructions}\n\n{goal}"}])
    error = None
    while True:
        root = api.load_events("session.history", sessionId=session)[offset:]
        if any(event["type"] == "turn/end" for event in root):
            break
        if time.monotonic() >= deadline:
            api.call("session.cancel", sessionId=session)
            root = api.load_events("session.history", sessionId=session)[offset:]
            error = "Hydra turn timed out"
            break
        time.sleep(0.25)
    children = api.call("subagent.list", parentSessionId=session)["entries"]
    child_events = []
    for child in children:
        if child["kind"] == "child" and child["id"] not in prior_children:
            child_events.extend(api.load_events("subagent.history", parentSessionId=session,
                                                childSessionId=child["id"], mode=child["mode"]))
    text = [block["text"] for event in root if event["type"] == "assistant/message"
            for block in event["data"]["message"]["content"] if block["type"] == "text"]
    page_reads = sum(event["type"] == "tool/call" and event["data"]["name"].startswith("browser_")
                     and event["data"]["name"] not in ("browser_task", "browser_close") for event in root + child_events)
    return {"model": f"{selected['provider']}:{selected['model']}", "mainInputTokens": count_usage(root), "childInputTokens": count_usage(child_events),
            "pageReads": page_reads, "summary": text[-1] if text else "", **({"error": error} if error else {})}
