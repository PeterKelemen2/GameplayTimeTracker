/** A promise that a test settles by hand, to hold a command in flight. */
export function deferred<T = unknown>() {
  const settle = { resolve: (_value: T) => {} }
  const promise = new Promise<T>((done) => (settle.resolve = done))
  return { promise, resolve: (value: T) => settle.resolve(value) }
}
