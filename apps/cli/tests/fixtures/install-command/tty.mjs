/** Simulate terminal handles for the assembled launcher, with ordinary pipe input. */
for (const stream of [process.stdin, process.stdout]) {
  Object.defineProperty(stream, 'isTTY', { value: process.env.HYDRA_INSTALL_TEST_TTY !== '0' })
}

if (process.env.HYDRA_INSTALL_TEST_DESKTOP === '1') {
  Object.defineProperty(process, 'platform', { value: 'win32' })
  Object.defineProperty(process, 'arch', { value: 'x64' })
}
