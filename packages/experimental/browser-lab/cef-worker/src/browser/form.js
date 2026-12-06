(function (mode, value, name, selector, expectedUrl) {
  'use strict'

  if ((expectedUrl !== null && expectedUrl !== document.URL) ||
      (this instanceof Document && (this !== document || this.defaultView !== window))) return 'The iframe document changed'
  let control = this instanceof Element ? this : null
  if (selector !== null) {
    const result = uniqueOpenSelector(selector)
    if (result.ambiguous) return 'Browser field selector is ambiguous'
    control = result.element
  }
  if (name !== null) {
    const escaped = CSS.escape(name)
    const matches = new Set(document.querySelectorAll(`[id="${escaped}"], [placeholder="${escaped}"]`))
    if (control) matches.add(control)
    if (matches.size > 1) return 'Browser field name is ambiguous'
    control = matches.values().next().value
  }
  if (!control?.isConnected || control.ownerDocument !== document) return 'Browser field is unavailable or was replaced'
  const disabled = ':disabled, [aria-disabled="true"], [inert]'
  if (control.matches('[readonly]')) return 'Browser field is disabled or read-only'
  for (let element = control; element; element = element.getRootNode().host) {
    if (element.closest(disabled)) return 'Browser field is disabled or read-only'
  }
  if (control.getClientRects().length === 0 || getComputedStyle(control).visibility !== 'visible') {
    return 'Browser field is hidden'
  }

  const type = control instanceof HTMLInputElement ? control.type : null
  if (mode === 'scoped' && type === 'password') return 'Use the Browser panel to fill a password field'
  const optionList = Array.isArray(value)
  if (optionList && !(control instanceof HTMLSelectElement && control.multiple)) return 'Expected a native multi-select control'
  if (mode !== 'text' && control instanceof HTMLSelectElement) {
    const options = Array.from(control.options)
    const selected = new Set()
    for (const label of optionList ? value : [value]) {
      const matches = options.filter(option => option.label === label && !option.matches(':disabled'))
      if (matches.length === 0) return 'No enabled select option has that label'
      if (optionList && matches.length !== 1) return 'The select option label is ambiguous'
      for (const option of matches) selected.add(option)
    }
    if (control.multiple) {
      for (const option of options) option.selected = selected.has(option)
    } else control.selectedIndex = selected.values().next().value.index
    control.dispatchEvent(new Event('input', { bubbles: true, composed: true }))
    control.dispatchEvent(new Event('change', { bubbles: true }))
    if (optionList) {
      const actual = Array.from(control.selectedOptions)
      if (!control.isConnected || control.ownerDocument !== document || actual.length !== selected.size ||
          actual.some(option => !selected.has(option))) return 'The browser field did not retain the requested options'
    }
    return null
  }
  if (mode === 'select') return 'Expected a native select control'

  if (mode !== 'text' && (type === 'checkbox' || type === 'radio')) {
    if (value !== 'true' && value !== 'false') return 'Checkbox and radio values must be true or false'
    if (type === 'radio' && value === 'false') return 'Select another radio option to clear this one'
    const checked = value === 'true'
    if (control.checked !== checked) control.click()
    return control.checked === checked ? null : 'The browser field did not retain its checked state'
  }
  if (['color', 'date', 'datetime-local', 'month', 'range', 'time', 'week'].includes(type)) {
    const constraint = document.createElement('input')
    constraint.type = type
    for (const key of ['min', 'max', 'step']) constraint[key] = control[key]
    constraint.value = value
    if (constraint.value !== value) return 'The value is invalid for this browser field'
    control.value = value
    control.dispatchEvent(new Event('input', { bubbles: true, composed: true }))
    control.dispatchEvent(new Event('change', { bubbles: true }))
    return null
  }

  const textInput = control instanceof HTMLTextAreaElement || ['email', 'number', 'password', 'search', 'tel', 'text', 'url'].includes(type)
  if (!textInput && !control.isContentEditable) return 'Expected an editable text field'
  if (control instanceof HTMLTextAreaElement || control.isContentEditable) value = value.replace(/\r\n?/g, '\n')
  if (type === 'number' && value && !Number.isFinite(Number(value))) return 'The value is invalid for this browser field'
  control.focus({ preventScroll: true })
  if (!control.isConnected || control.getRootNode().activeElement !== control ||
      (expectedUrl !== null && expectedUrl !== document.URL)) return 'Browser field lost focus'
  if (textInput) {
    if (control.value === value) return null
    control.select()
  } else {
    const selected = document.createRange()
    selected.selectNodeContents(control)
    const selection = document.getSelection()
    selection.removeAllRanges()
    selection.addRange(selected)
  }
  // Keep the focus check and Chromium's edit command in the same renderer task.
  document.execCommand(value === '' ? 'delete' : 'insertText', false, value)
  return (textInput ? control.value : control.innerText) === value ? null : 'The browser field did not retain the requested value'
})
