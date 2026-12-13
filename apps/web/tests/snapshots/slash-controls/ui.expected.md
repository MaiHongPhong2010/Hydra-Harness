## Reasoning choices

- textbox "Filter options":
  - /placeholder: Search…
- listbox "/reasoning matches":
  - option "Default" [selected]:
    - text: Default
    - img
  - option "Off"
  - option "High"

## Unsupported processing tier

- alert:
  - text: The selected model does not support processing tier selection. No preference was changed.
  - button "Retry"

## Session model status

- textbox "Filter options":
  - /placeholder: Search…
  - text: think
- listbox "/status matches":
  - option "Selected model think" [selected]

## Share privacy confirmation

- dialog "Chat transcript":
  - heading "Chat transcript" [level=2]
  - button "Close":
    - img
  - img
  - paragraph: Review the exported text for secrets and personal information before sending it. Reasoning, tool results, attachments, drafts, and private logs are excluded. Nothing is uploaded automatically.
  - checkbox "I will review the text before sending it"
  - text: I will review the text before sending it
  - button "Cancel"
  - button "Continue" [disabled]
