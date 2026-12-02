(() => {
  let control = document.activeElement
  while (control?.shadowRoot?.activeElement) control = control.shadowRoot.activeElement
  const selected = typeof control?.selectionStart === 'number'
    ? control.selectionStart !== control.selectionEnd
    : document.getSelection()?.isCollapsed === false
  if (selected) document.execCommand('delete')
})()
