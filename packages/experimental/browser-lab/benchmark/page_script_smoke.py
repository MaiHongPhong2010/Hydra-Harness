"""Exercise the gated Browser JavaScript tools through a Windows Hydra session."""

import os
from unittest.mock import patch

from bench import desktop
from context_smoke import Fixture, check, origin, serving, session, turn
from hydra_driver import Hydra
from smoke_agent import MockModel


class ScriptModel(MockModel):
    def decide(self, body):
        tools = {tool["function"]["name"] for tool in body.get("tools", [])}
        if not tools:
            return None, "CEF script fixture"
        check({"browser_execute_javascript", "browser_execute_page_javascript", "browser_evaluate"} <= tools,
              "The opted-in Host did not expose the JavaScript tools")
        results = [message["content"] for message in body["messages"] if message["role"] == "tool"]
        if not results:
            return ("browser_execute_page_javascript", {
                "script": "globalThis.fixtureWorld = 'page-marker'; document.body.dataset.mark = 'shared-dom'; return globalThis.fixtureWorld;",
            }), None
        if len(results) == 1:
            check("page-marker" in results[-1], f"The page world did not execute: {results[-1]}")
            return ("browser_evaluate", {
                "script": "return [typeof globalThis.fixtureWorld, document.body.dataset.mark];",
            }), None
        if len(results) == 2:
            check('["undefined","shared-dom"]' in results[-1], f"The isolated world read the wrong values: {results[-1]}")
            return ("browser_execute_javascript", {"script": "return document.querySelector('h1').textContent;"}), None
        check('"Amber fixture"' in results[-1], f"The isolated script did not read the assigned page: {results[-1]}")
        return None, "Verified both Browser JavaScript worlds"


def main():
    with serving(Fixture) as site, serving(ScriptModel) as model:
        model.errors, model.pause_action = [], False
        with patch.dict(os.environ, HYDRA_CEF_LAB_EXPERIMENTAL_SCRIPT_EXECUTION="1"):
            with desktop("cef-memory", origin(site), False, origin(model)) as page:
                api = Hydra(page.request("host"))
                api.call("settings.update", ns="browser-electron", patch={"browserPermissions": {"browsing": "allow"}})
                page.goto(origin(site) + "/a")
                parent = session(api)
                turn(api, parent, "Check both JavaScript worlds in the Browser fixture", "Verified both Browser JavaScript worlds", model.errors)
                history = api.load_events("session.history", sessionId=parent)
                calls = [event["data"]["name"] for event in history if event["type"] == "tool/call"]
                check(calls == ["browser_execute_page_javascript", "browser_evaluate", "browser_execute_javascript"], calls)
                page.request("takeover")
    print("CEF executed and logged all three enabled JavaScript tools through the Hydra session")


if __name__ == "__main__":
    main()
