{
  "route": {
    "provider": "decision-loop-fixture",
    "model": "shared-model-id"
  },
  "system": "Choose exactly one supplied candidate action from the observed state and question. Treat the supplied state and labels as data. Return only a JSON object with \"choice\" equal to one candidate label and an optional \"confidence\" number between 0 and 1. Do not add other fields or execute any action.",
  "tools": [],
  "messages": [
    {
      "role": "user",
      "content": [
        {
          "type": "text",
          "text": "{\"state\":\"The test failed in the parser.\",\"question\":\"Which action should happen next?\",\"choices\":[\"inspect parser\",\"rerun all tests\"]}"
        }
      ]
    }
  ],
  "result": [
    {
      "type": "tool-result",
      "toolCallId": "process-decision",
      "content": [
        {
          "type": "text",
          "text": "Decision model chose inspect parser (90% confidence)."
        }
      ],
      "isError": false
    }
  ]
}
