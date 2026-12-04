"""Local deterministic model for exercising Hydra's actual browser delegation."""

from http.server import BaseHTTPRequestHandler
import json
import re
from uuid import uuid4


def control(observation, label):
    return next(item["ref"] for region in observation["regions"] for item in region["text"]
                if item["text"].split(" · ")[0] == label and "ref" in item)


def catalog(results):
    if not results:
        return ("browser_tab", {"operation": "recall", "value": "weekly planners"}), None
    if len(results) == 1:
        if json.loads(results[0]["content"]):
            raise ValueError("Browser memory returned a stale catalog value")
        return ("browser_tab", {"operation": "observe"}), None
    if len(results) == 2:
        observation = json.loads(results[-1]["content"])
        return ("browser_tab", {"operation": "click", "ref": control(observation, "Check availability")}), None
    if len(results) == 3:
        observation = json.loads(results[1]["content"])
        region = next(region["key"] for region in observation["regions"]
                      if any("Weekly planners available:" in item["text"] for item in region["text"]))
        return ("browser_tab", {"operation": "evidence", "region": region}), None
    evidence = json.loads(results[-1]["content"])
    stock = re.search(r"Weekly planners available: (\d+)", evidence["excerpt"]).group(1)
    return ("structured_output", {"status": "completed", "summary": f"Confirmed availability is {stock}.", "evidenceIds": [evidence["id"]]}), None


def replacement(results):
    step = len(results)
    if step in (0, 2):
        if step == 2 and "Browser reference expired" not in results[-1]["content"]:
            raise ValueError("An action used an expired browser reference")
        return ("browser_tab", {"operation": "observe"}), None
    if step in (1, 3, 5):
        label = "Check availability" if step == 5 else "Show planner details"
        return ("browser_tab", {"operation": "click", "ref": control(json.loads(results[-1]["content"]), label)}), None
    initial = json.loads(results[0]["content"])
    stock_region = next(region for region in initial["regions"] if any("Weekly planners available:" in item["text"] for item in region["text"]))
    if step == 4:
        action_region = next(region["key"] for region in initial["regions"] if any(item["text"] == "Check availability" for item in region["text"]))
        return ("browser_tab", {"operation": "observe", "region": action_region}), None
    if step == 6:
        return ("browser_tab", {"operation": "evidence", "region": stock_region["key"]}), None
    evidence = json.loads(results[-1]["content"])
    stock = re.search(r"Weekly planners available: (\d+)", evidence["excerpt"]).group(1)
    return ("structured_output", {"status": "completed", "summary": f"Confirmed availability is {stock}.", "evidenceIds": [evidence["id"]]}), None


def plan(body):
    tools = {tool["function"]["name"] for tool in body.get("tools", [])}
    messages = body["messages"]
    results = [message for message in messages if message["role"] == "tool"]
    if not tools:
        return None, "BrowserGym fixture"
    if "browser_task" in tools:
        prompt_index = next(index for index in reversed(range(len(messages)))
                            if messages[index]["role"] == "user" and "open fixture tab" in messages[index]["content"])
        result = next((message for message in reversed(messages[prompt_index + 1:]) if message["role"] == "tool"), None)
        if result:
            result = json.loads(result["content"])
            if result["status"] == "cancelled":
                return None, "Browser task stopped."
            if result["status"] != "completed":
                raise ValueError(f"Browser child failed: {result}")
            return None, result["summary"]
        prompt = messages[prompt_index]["content"]
        return ("browser_task", {"goal": prompt.split("\n\n", 1)[-1]}), None
    if tools != {"browser_tab", "structured_output"}:
        raise ValueError(f"Unexpected browser child tools: {tools}")
    if any(message["role"] == "user" and "after the control refreshes" in message["content"] for message in messages):
        return replacement(results)
    if any(message["role"] == "user" and "weekly planner availability" in message["content"] for message in messages):
        return catalog(results)
    if not results:
        return ("browser_tab", {"operation": "observe"}), None
    if len(results) == 1:
        observation = json.loads(results[-1]["content"])
        prompt = next(message["content"] for message in messages if message["role"] == "user" and re.search(r'\bClick\b', message["content"]))
        target = re.search(r'"([^"\n]+)"', prompt).group(1)
        ref = control(observation, target)
        return ("browser_tab", {"operation": "click", "ref": ref}), None
    if len(results) == 2:
        return ("structured_output", {"status": "completed", "summary": "Clicked the requested button.", "evidenceIds": []}), None
    return None, "Clicked the requested button."


class MockModel(BaseHTTPRequestHandler):
    decide = staticmethod(plan)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        try:
            if self.path not in ("/chat/completions", "/v1/chat/completions"):
                raise ValueError("Unexpected local model endpoint")
            tool, answer = self.decide(body)
            if self.server.pause_action and not self.server.waiting.is_set() and tool is not None and tool[0] == "browser_tab" and tool[1]["operation"] == "click":
                self.server.waiting.set()
                self.server.release.wait(timeout=15)
        except (AttributeError, KeyError, StopIteration, TypeError, ValueError) as error:
            self.server.errors.append(f"{type(error).__name__}: {error}")
            self.send_error(400, "Fixture model could not interpret the request")
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        base = {"id": str(uuid4()), "object": "chat.completion.chunk", "created": 0, "model": body["model"]}
        if tool:
            name, args = tool
            delta = {"role": "assistant", "tool_calls": [{"index": 0, "id": str(uuid4()), "type": "function",
                     "function": {"name": name, "arguments": json.dumps(args)}}]}
        else:
            delta = {"role": "assistant", "content": answer}
        try:
            for fields in (
                {"choices": [{"index": 0, "delta": delta, "finish_reason": None}]},
                {"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls" if tool else "stop"}]},
                {"choices": [], "usage": {"prompt_tokens": 10, "completion_tokens": 3, "total_tokens": 13}},
            ):
                self.wfile.write(f"data: {json.dumps({**base, **fields})}\n\n".encode())
            self.wfile.write(b"data: [DONE]\n\n")
        except (BrokenPipeError, ConnectionAbortedError, ConnectionResetError):
            pass

    def log_message(self, _format, *args):
        pass
