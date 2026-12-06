"""BrowserGym task definitions for reload, modal and stale-ref behavior."""

import re
from urllib.parse import urlencode

from browsergym.core.task import AbstractBrowserTask


class CatalogTask(AbstractBrowserTask):
    def __init__(self, seed, base_url, mode, phase):
        super().__init__(seed)
        self.mode = mode
        self.phase = phase
        self.url = base_url + "/hydra-catalog.html?" + urlencode({"seed": seed, "case": mode, "phase": phase})

    @classmethod
    def get_task_id(cls):
        return "hydra.catalog"

    def setup(self, page):
        page.goto(self.url)
        if self.mode == "memory" and self.phase == "stable":
            return ("Report the current weekly planner availability. First try browser_tab recall for 'weekly planners'. "
                    "Use verified recalled evidence when available. Otherwise observe and capture the planner availability region."), {}
        if self.mode == "replacement":
            return "Open the planner details after the control refreshes, then check availability and report the confirmed count.", {}
        goal = "Check weekly planner availability and report the confirmed count. Resolve any dialog in the way."
        if self.mode == "memory":
            goal += " Capture the planner availability region as evidence if your browser tool supports evidence."
        return goal, {}

    def validate(self, page, chat_messages):
        result = page.evaluate("() => window.fixtureResult") if page.url == self.url else None
        if result is None:
            return 0.0, True, "", {"error": "wrong fixture page"}
        answer = " ".join(str(message.get("message", "")) for message in chat_messages)
        verified = re.search(rf"(?<!\d){result['stock']}(?!\d)", answer) is not None
        stable = self.mode == "memory" and self.phase == "stable"
        confirmed = stable or result["checked"]
        completed = confirmed and verified and (self.mode != "replacement" or result["updated"])
        return float(completed), bool(confirmed), "", {"verified": verified}

    def teardown(self):
        pass
