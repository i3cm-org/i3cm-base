// The check of API paths, on its own so that pages loading no module code (the operator page) need
// nothing else of @i3cm/ui.
/**
 * A path of the API, or a TypeError. Only a path with one leading slash passes: no scheme, no
 * `//host`, no `/\host` and no tab or line break (URL parsing drops those and turns `/\t/host`
 * into `//host`), so a token sent along never reaches another host.
 */
export function apiPath(path) {
  if (typeof path !== "string" || !path.startsWith("/") || /^\/[\/\\]/.test(path) || /[\t\n\r]/.test(path))
    throw new TypeError("api(path): the path must start with a single / and name a path of the API");
  return path;
}
