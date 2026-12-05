(function (hit) {
  if (!this.current(true)) return 'The iframe target changed. Find it again before acting.'
  const element = this.element
  let node = hit?.nodeType === Node.ELEMENT_NODE ? hit : hit?.parentElement
  if (!node?.isConnected || node.ownerDocument !== element.ownerDocument || !element.contains(node)) {
    return 'The iframe target moved or is covered. Find it again before acting.'
  }
  const fileInput = node => node?.localName === 'input' && node.type === 'file'
  for (; node; node = node.parentElement) {
    if (fileInput(node) || fileInput(node.closest('label')?.control)) {
      return 'File selection is unavailable. Use the approved upload tool.'
    }
    if (node.inert || node.matches(':disabled,[aria-disabled=true],[hidden],[aria-hidden=true],iframe,frame,object,embed')) {
      return 'Choose an enabled iframe target.'
    }
  }
  return null
})
