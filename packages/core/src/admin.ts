// The admin client: provider configuration, the models offered to users, and durable memory
// (PROTOCOL.md §7.5–7.6). The host mounts the admin router behind its operator authorization;
// this client talks to that mount through its own transport.

import type {
  ConfigResponse,
  ConnectionTest,
  MemoryEntry,
  MemoryKind,
  MemoryPolicy,
  MemoryScope,
  ModelsResponse,
  OfferDraft,
  ProviderDraft,
  ProviderTrial,
  ResolvedModel
} from "./protocol";
import type { Transport } from "./transport";

import { request } from "./transport";

export interface AdminClient {
  fetchConfig: () => Promise<ConfigResponse>;
  /**
   * Save the provider `id`, set up now or before (the model's facts are measured with it).
   */
  saveProvider: (id: string, draft: ProviderDraft) => Promise<ConfigResponse>;
  /**
   * Switch the assistant on or off and choose the active provider.
   */
  setState: (patch: { enabled?: boolean; active?: string }) => Promise<ConfigResponse>;
  deleteProvider: (id: string) => Promise<ConfigResponse>;
  /**
   * Replace the models offered to users beside the default (each one's facts are measured with
   * it). An empty list offers the default alone.
   */
  saveOffered: (models: OfferDraft[]) => Promise<ConfigResponse>;
  /**
   * One real completion against the (possibly unsaved) configuration.
   */
  testProvider: (trial: ProviderTrial) => Promise<ConnectionTest>;
  resolveModel: (trial: ProviderTrial) => Promise<ResolvedModel>;
  listModels: (trial: ProviderTrial) => Promise<ModelsResponse>;
  fetchMemoryPolicy: () => Promise<MemoryPolicy>;
  saveMemoryPolicy: (policy: MemoryPolicy) => Promise<MemoryPolicy>;
  listMemories: (filter?: { scope?: MemoryScope; scopeKey?: string }) => Promise<MemoryEntry[]>;
  createMemory: (entry: { scope: MemoryScope; scope_key?: string; kind: MemoryKind; content: string }) => Promise<MemoryEntry>;
  updateMemory: (id: string, edit: { kind: MemoryKind; content: string; disabled: boolean }) => Promise<MemoryEntry>;
  deleteMemory: (id: string) => Promise<void>;
}

function providerPath(id: string): string {
  return `/config/providers/${encodeURIComponent(id)}`;
}

function memoryPath(id: string): string {
  return `/memories/${encodeURIComponent(id)}`;
}

export function createAdminClient(transport: Transport): AdminClient {
  const call = async <T>(method: "GET" | "POST" | "PUT" | "DELETE", path: string, body?: unknown): Promise<T> => await request<T>(await transport(path, body === undefined ? { method } : { method, body }));

  return {
    fetchConfig: async () => await call("GET", "/config"),
    saveProvider: async (id, draft) => await call("PUT", providerPath(id), draft),
    setState: async patch => await call("PUT", "/config/state", patch),
    deleteProvider: async id => await call("DELETE", providerPath(id)),
    saveOffered: async models => await call("PUT", "/config/offered", { models }),
    testProvider: async trial => await call("POST", "/config/test", trial),
    resolveModel: async trial => await call("POST", "/config/resolve", trial),
    listModels: async trial => await call("POST", "/config/models", trial),
    fetchMemoryPolicy: async () => await call("GET", "/memory/policy"),
    saveMemoryPolicy: async policy => await call("PUT", "/memory/policy", policy),
    listMemories: async (filter = {}) => {
      const query = new URLSearchParams();

      if (filter.scope !== undefined) {
        query.set("scope", filter.scope);
      }

      if (filter.scopeKey !== undefined) {
        query.set("scope_key", filter.scopeKey);
      }

      const suffix = query.size > 0 ? `?${query.toString()}` : "";
      const body = await call<{ memories: MemoryEntry[] }>("GET", `/memories${suffix}`);

      return body.memories;
    },
    createMemory: async entry => await call("POST", "/memories", entry),
    updateMemory: async (id, edit) => await call("PUT", memoryPath(id), edit),
    deleteMemory: async id => {
      await call<undefined>("DELETE", memoryPath(id));
    }
  };
}
