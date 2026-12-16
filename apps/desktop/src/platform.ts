/** True when the webview runs on Windows. Used for the file picker filter and for example paths. */
export const isWindows = (): boolean => /windows/i.test(navigator.userAgent)
