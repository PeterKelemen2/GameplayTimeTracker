// Segment-based path matching and building.
//
// Precedence: at the first segment where two routes of the same length differ, a static segment beats a
// param. Routes with the same shape keep declaration order. So `/games/new` wins over `/games/:id`
// wherever it is declared.

/** `segments` hold `:name` for params; `rank` has one digit per segment (0 static, 1 param). */
export interface CompiledRoute {
  name: string
  segments: string[]
  rank: string
}

const isParam = (segment: string): boolean => segment.startsWith(':')

/** Splits `/a/b/` into `['a', 'b']`. One trailing slash is ignored; inner empty segments are kept. */
function split(path: string): string[] | null {
  if (!path.startsWith('/')) return null
  const body = path.slice(1).replace(/\/$/, '')
  return body === '' ? [] : body.split('/')
}

function decode(segment: string): string | null {
  try {
    return decodeURIComponent(segment)
  } catch {
    return null // A malformed escape such as `%E0%A4%A` means "no match", never a thrown URIError.
  }
}

/** Compiles a route table into match order (a stable sort, so ties keep declaration order). */
export function compile(routes: Record<string, { path: string }>): CompiledRoute[] {
  return Object.entries(routes)
    .map(([name, { path }]) => {
      const segments = split(path)
      if (!segments || segments.includes('')) {
        throw new Error(`Route "${name}": the path must start with "/" and have no empty segments`)
      }
      return { name, segments, rank: segments.map((s) => (isParam(s) ? 1 : 0)).join('') }
    })
    .toSorted((a, b) => a.rank.localeCompare(b.rank))
}

/** Matches an encoded path against routes in match order. Params come back decoded. */
export function match(routes: CompiledRoute[], path: string) {
  const parts = split(path)?.map(decode)
  if (!parts || parts.includes(null)) return null
  for (const { name, segments } of routes) {
    const params: Record<string, string> = {}
    const matches = (s: string, i: number): boolean =>
      isParam(s) ? (params[s.slice(1)] = parts[i] as string) !== '' : s === parts[i]
    // A param never matches an empty segment, and a segment never holds a raw `/`.
    if (segments.length === parts.length && segments.every(matches)) return { name, params }
  }
  return null
}

/** Builds the encoded path, and picks exactly the route's own params. */
export function build(route: CompiledRoute, params: Record<string, string> = {}) {
  const picked: Record<string, string> = {}
  const parts = route.segments.map((s) => {
    if (!isParam(s)) return encodeURIComponent(s)
    const value = params[s.slice(1)]
    // URLs drop `.` and `..` segments (even as `%2E`), so those values could not round-trip.
    if (typeof value !== 'string' || /^\.{0,2}$/.test(value)) {
      throw new Error(`Route "${route.name}": param "${s.slice(1)}" must not be empty, "." or ".."`)
    }
    return encodeURIComponent((picked[s.slice(1)] = value))
  })
  return { path: `/${parts.join('/')}`, params: Object.freeze(picked) }
}
