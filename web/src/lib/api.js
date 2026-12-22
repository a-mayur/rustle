/** Error from the server, or status 0 when it cannot be reached. */
export class ApiError extends Error {
  constructor(status, message) {
    super(message);
    this.status = status;
  }
}

/** Call the Rustle API. Returns the parsed body, or null for 204. */
export async function api(method, path, body) {
  let res;
  try {
    res = await fetch(`/api${path}`, {
      method,
      headers: body === undefined ? {} : { 'content-type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch {
    throw new ApiError(0, 'Cannot reach the Rustle server.');
  }
  if (res.status === 204) return null;
  const text = await res.text();
  let data = null;
  try {
    data = JSON.parse(text);
  } catch {
    // A proxy error page or a plain-text rejection; reported below.
  }
  if (!res.ok) {
    throw new ApiError(res.status, data?.error ?? `The server answered HTTP ${res.status}.`);
  }
  return data;
}
