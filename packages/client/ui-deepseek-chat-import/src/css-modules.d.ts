/** Class names emitted by the shared client CSS Modules build. */
declare module '*.module.css' {
  const classes: Record<string, string>
  export default classes
}
