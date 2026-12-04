/* Native menu only. Values remain in this invocation and are never returned. */
(command => {
  if (window !== window.top || location.origin !== command.expectedOrigin) return { filled: 0 }
  const eligible = element => (element instanceof HTMLInputElement
    || element instanceof HTMLTextAreaElement || element instanceof HTMLSelectElement)
    && !element.disabled && !element.readOnly && !element.hidden
    && element.type !== 'hidden' && element.getClientRects().length > 0
    && getComputedStyle(element).visibility !== 'hidden'
  const target = document.elementFromPoint(command.x, command.y)
  if (!eligible(target)) return { filled: 0 }
  const scope = target.form ?? document
  const inputs = Array.from(scope.querySelectorAll('input,textarea,select')).filter(eligible)
  const autocomplete = element => (element.autocomplete || '').toLowerCase().trim().split(/\s+/u).at(-1)
  const set = (element, value) => {
    const prototype = element instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype
      : element instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLInputElement.prototype
    Object.getOwnPropertyDescriptor(prototype, 'value').set.call(element, value)
    element.dispatchEvent(new Event('input', { bubbles: true }))
    element.dispatchEvent(new Event('change', { bubbles: true }))
  }
  let filled = 0
  if (command.kind === 'login') {
    const password = inputs.find(input => input instanceof HTMLInputElement && input.type === 'password'
      && autocomplete(input) !== 'new-password')
    if (!password) return { filled: 0 }
    const username = inputs.find(input => input instanceof HTMLInputElement
      && ['text', 'email'].includes(input.type) && autocomplete(input) === 'username')
      ?? inputs.filter(input => ['text', 'email'].includes(input.type)
        && !(input.autocomplete || '').match(/one-time-code|new-password/iu)
        && (input.compareDocumentPosition(password) & Node.DOCUMENT_POSITION_FOLLOWING)).at(-1)
    if (username) { set(username, command.username); filled++ }
    set(password, command.password)
    filled++
  } else if (command.kind === 'contact') {
    const names = { name: 'name', 'given-name': 'givenName', 'additional-name': 'additionalName',
      'family-name': 'familyName', organization: 'organization', email: 'email', tel: 'tel',
      'address-line1': 'addressLine1', 'address-line2': 'addressLine2',
      'address-level2': 'city', 'address-level1': 'region', 'postal-code': 'postalCode', country: 'countryCode' }
    for (const input of inputs) {
      if (['password', 'file', 'checkbox', 'radio', 'submit', 'button'].includes(input.type)) continue
      const key = names[autocomplete(input)]
      if (!key || typeof command.fields[key] !== 'string') continue
      const value = command.fields[key]
      if (input instanceof HTMLSelectElement && !Array.from(input.options).some(option => option.value === value)) continue
      set(input, value)
      filled++
    }
  }
  return { filled }
})
