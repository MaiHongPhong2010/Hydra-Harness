function (url, kind, x, y, data) {
  if (document.URL !== url) return false
  const target = document.elementFromPoint(x, y)
  if (target?.matches('iframe,frame')) return false
  const scope = target?.closest('form') ?? document
  const tokens = control => (control.getAttribute('autocomplete') ?? '').toLowerCase().trim().split(/\s+/u)
  const usable = control => control.isConnected && !control.matches(':disabled') && !control.readOnly
    && control.getClientRects().length > 0 && getComputedStyle(control).visibility === 'visible'
    && !(control instanceof HTMLInputElement && ['button', 'checkbox', 'file', 'hidden', 'image', 'radio', 'reset', 'submit'].includes(control.type))
  const inputs = [...scope.querySelectorAll('input')].filter(usable)
  function set(control, value) {
    if (!control || typeof value !== 'string' || document.URL !== url || !scope.contains(control) || !usable(control)) return false
    let prototype = HTMLInputElement.prototype
    if (control instanceof HTMLTextAreaElement) prototype = HTMLTextAreaElement.prototype
    if (control instanceof HTMLSelectElement) {
      const option = [...control.options].find(option => !option.matches(':disabled') && option.value.toLowerCase() === value.toLowerCase())
      if (!option) return false
      value = option.value
      prototype = HTMLSelectElement.prototype
    }
    Object.getOwnPropertyDescriptor(prototype, 'value').set.call(control, value)
    control.dispatchEvent(new Event('input', { bubbles: true, composed: true }))
    control.dispatchEvent(new Event('change', { bubbles: true, composed: true }))
    return true
  }

  if (kind === 'login') {
    const passwords = inputs.filter(input => input.type === 'password' && !tokens(input).includes('new-password'))
    const current = passwords.filter(input => tokens(input).includes('current-password'))
    const candidates = current.length > 0 ? current : passwords
    if (candidates.length > 1) return false
    const password = candidates[0]
    const identity = inputs.filter(input => input.form === password?.form || password === undefined)
      .filter(input => ['email', 'text', 'search', 'url', 'tel'].includes(input.type))
    const username = identity.find(input => tokens(input).includes('username'))
      ?? identity.find(input => input.type === 'email')
      ?? (password === undefined && scope === document ? undefined : identity[0])
    const filled = set(username, data.username)
    return set(password, data.password) || filled
  }

  const fields = {
    name: 'name', 'given-name': 'givenName', 'additional-name': 'additionalName', 'family-name': 'familyName',
    organization: 'organization', email: 'email', tel: 'tel', 'address-line1': 'addressLine1', 'address-line2': 'addressLine2',
    'address-level2': 'city', 'address-level1': 'region', 'postal-code': 'postalCode', country: 'countryCode',
  }
  let filled = false
  for (const control of scope.querySelectorAll('input[autocomplete],select[autocomplete],textarea[autocomplete]')) {
    if (control instanceof HTMLInputElement && control.type === 'password') continue
    const token = tokens(control).findLast(token => Object.hasOwn(fields, token) || token === 'street-address')
    if (!token) continue
    const value = token === 'street-address'
      ? [data.addressLine1, data.addressLine2].filter(line => typeof line === 'string').join('\n')
      : data[fields[token]]
    if (value) filled = set(control, value) || filled
  }
  return filled
}
