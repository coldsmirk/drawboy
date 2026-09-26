// The HTTP seam shared by the chat and admin clients.

/**
 * One request against a mount (`path` is mount-relative): the host's adapter prepends its base
 * URL, carries its authentication, and returns the raw `Response`.
 */
export type Transport = (path: string, init: TransportInit) => Promise<Response>;

export interface TransportInit {
  method: "GET" | "POST" | "PUT" | "DELETE";
  body?: unknown;
  signal?: AbortSignal;
}

/**
 * A request the server refused: its status, and the protocol's error code and message (a body
 * that was not the protocol's error shape keeps its text as the message).
 */
export class TransportError extends Error {
  readonly status: number;
  readonly code: string;

  constructor(status: number, code: string, message: string) {
    super(message);
    this.name = "TransportError";
    this.status = status;
    this.code = code;
  }
}

function errorOf(status: number, text: string): TransportError {
  try {
    const body = JSON.parse(text) as { error?: { code?: unknown; message?: unknown } };
    const { code, message } = body.error ?? {};

    if (typeof code === "string" && typeof message === "string") {
      return new TransportError(status, code, message);
    }
  } catch {
    // Not the protocol's error shape.
  }

  return new TransportError(status, "http_error", text || `the request failed with status ${status}`);
}

/**
 * A response's JSON body, or its refusal as a {@link TransportError}. A `204` resolves to
 * `undefined`.
 */
export async function request<T>(response: Response): Promise<T> {
  if (!response.ok) {
    throw errorOf(response.status, await response.text().catch(() => ""));
  }

  if (response.status === 204) {
    return undefined as T;
  }

  return await response.json() as T;
}
