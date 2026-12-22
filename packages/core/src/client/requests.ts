// The requests the client makes of the server.

import type { AssistantClientAdapters } from "../client";
import type { SessionDetail } from "../protocol";
import type { Transport, TransportInit } from "../transport";
import type { Notices } from "./notices";

import { PROTOCOL_HEADER, PROTOCOL_VERSION } from "../protocol";
import { request, TransportError } from "../transport";
import { isolate } from "./isolate";

export function sessionPath(id: string): string {
  return `/sessions/${encodeURIComponent(id)}`;
}

export interface Requests {
  /**
   * One request's response as it comes, for the turn that streams it: its protocol is checked and
   * its `401` told by whoever reads it.
   */
  transport: Transport;
  checkProtocol: (response: Response) => void;
  /**
   * Tell the host of a `401`.
   */
  unauthorized: (error: unknown) => void;
  /**
   * One request's JSON answer; a 401 reaches the host first.
   */
  call: <T>(path: string, init: TransportInit) => Promise<T>;
  /**
   * A session read that bypasses every cache (reconciliation needs the server's word).
   */
  readSession: (id: string) => Promise<SessionDetail>;
}

export function createRequests(adapters: AssistantClientAdapters, notices: Notices): Requests {
  let warnedProtocol = false;

  function checkProtocol(response: Response): void {
    const header = response.headers.get(PROTOCOL_HEADER);

    if (!warnedProtocol && header !== null && Number(header) !== PROTOCOL_VERSION) {
      warnedProtocol = true;
      notices.raise({ code: "protocol_mismatch" });
    }
  }

  function unauthorized(error: unknown): void {
    const handler = adapters.onUnauthorized;

    if (handler && error instanceof TransportError && error.status === 401) {
      isolate(() => handler(error));
    }
  }

  async function call<T>(path: string, init: TransportInit): Promise<T> {
    const response = await adapters.transport(path, init);

    checkProtocol(response);

    try {
      return await request<T>(response);
    } catch (error) {
      unauthorized(error);
      throw error;
    }
  }

  return {
    transport: (path, init) => adapters.transport(path, init),
    checkProtocol,
    unauthorized,
    call,
    readSession: async id => await call<SessionDetail>(sessionPath(id), { method: "GET" })
  };
}
