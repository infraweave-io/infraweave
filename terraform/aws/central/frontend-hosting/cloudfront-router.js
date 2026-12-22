// CloudFront Function (viewer-request) — SPA routing for the InfraWeave frontend.
//
// The site is a single-page app hosted in one bucket:
//   - production build at the bucket root
//   - each PR preview under a /pr-<N>/ prefix
//
// Real assets (paths with a file extension) are served as-is. Extensionless
// paths are client-side routes and must fall back to the matching index.html
// so deep links resolve.
function handler(event) {
  var req = event.request;
  var uri = req.uri;

  // Real asset (has a file extension) -> serve as-is.
  if (uri.match(/\.[a-zA-Z0-9]+$/)) {
    return req;
  }

  // PR preview subpath (/pr-123/anything) -> that preview's index.html.
  var m = uri.match(/^\/(pr-\d+)\//);
  if (m) {
    req.uri = '/' + m[1] + '/index.html';
    return req;
  }

  // Everything else -> production index.html.
  req.uri = '/index.html';
  return req;
}
