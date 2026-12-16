// The time zone that the stats page sends to the core (ADR 0022): the IANA name of the webview's zone, as WebView2
// and WebKitGTK give it. The page does no zone arithmetic. When the name is empty or unknown, the core refuses it
// and the page shows the error; nothing falls back to UTC.

/** The IANA name of the zone the webview runs in, or an empty text when the engine does not say. */
export function localTimeZone(): string {
  return Intl.DateTimeFormat().resolvedOptions().timeZone ?? ''
}
