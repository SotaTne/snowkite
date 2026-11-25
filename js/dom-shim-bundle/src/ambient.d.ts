// Minimal ambient shims for Cloudflare Workers & CDP types referenced by
// upstream Kitesurf type definitions so `tsc --noEmit` can typecheck Snowkite's
// glue modules together with upstream `internal-state.ts` and `jsrpc-types`.

declare namespace Rpc {
  class RpcTarget {}
  type RpcTargetBranded = Record<string, unknown>;
  type WorkerEntrypointBranded = Record<string, unknown>;
  type Stub<T> = T;
  type Provider<T, _R = unknown> = T;
}

interface Fetcher<_T = unknown> {
  fetch(input: RequestInfo | URL, init?: RequestInit): Promise<Response>;
}

declare module "devtools-protocol" {
  export namespace Protocol {
    export namespace DOM {
      export type Node = Record<string, unknown>;
      export type BackendNodeId = number;
      export type Rect = { x: number; y: number; width: number; height: number };
      export type GetDocumentResponse = Record<string, unknown>;
      export type QuerySelectorResponse = Record<string, unknown>;
      export type QuerySelectorAllResponse = Record<string, unknown>;
      export type DescribeNodeResponse = Record<string, unknown>;
      export type GetAttributesResponse = Record<string, unknown>;
    }
    export namespace Accessibility {
      export type AXNode = Record<string, unknown>;
    }
    export namespace Runtime {
      export type RemoteObject = Record<string, unknown>;
      export type ExceptionDetails = Record<string, unknown>;
    }
    export namespace CSS {
      export type CSSComputedStyleProperty = Record<string, unknown>;
      export type GetMatchedStylesForNodeResponse = Record<string, unknown>;
      export type GetComputedStyleForNodeResponse = Record<string, unknown>;
    }
  }
}

declare module "webmcp-types" {
  export interface ModelContextTool {
    name: string;
    description?: string;
    inputSchema?: Record<string, unknown>;
  }
}
