// Generated from the registered operations of Auction. Do not edit.

export type Above = {
  lot: string;
  price: number;
};

export type Bid = {
  /** In cents. */
  amount: number;
  lot: string;
};

/** Something for sale. */
export type Lot = {
  id: string;
  /** Nobody yet when absent. */
  leader: string | null;
  /** In cents. */
  price: number;
  title: string;
};

/** Every operation: what it takes and what it returns. */
export interface Operations {
  /** Offer more than the current price */
  "lots.bid": { input: Bid; output: Lot };
  /** Every lot with its current price */
  "lots.list": { input: undefined; output: Array<Lot> };
  /** Wait for a price above the given one */
  "lots.outbid": { input: Above; output: Lot };
}

export type OperationName = keyof Operations;

type CallArguments<N extends OperationName> =
  [Operations[N]["input"]] extends [undefined]
    ? [input?: undefined, options?: CallOptions]
    : [input: Operations[N]["input"], options?: CallOptions];

export interface CallOptions {
  /** Aborting asks the server to stop. The call then ends with its reply. */
  signal?: AbortSignal;
}

/** A failed call. Status 0 means the connection failed, not the operation. */
export class OperationError extends Error {
  readonly status: number;
  readonly code: string;
  readonly data: unknown;

  constructor(status: number, code: string, detail: string, data?: unknown) {
    super(detail);
    this.name = "OperationError";
    this.status = status;
    this.code = code;
    this.data = data;
  }
}

interface PendingCall {
  resolve(value: unknown): void;
  reject(error: OperationError): void;
  /** Pieces of a long reply. */
  parts: string[];
  release(): void;
}

/** Calls operations over one open WebSocket. It does not reconnect. */
export class OperationClient {
  /** Receives errors that belong to no call. */
  onnotice: ((error: OperationError) => void) | null = null;
  /** Settles when the connection has ended. */
  readonly closed: Promise<void>;
  readonly #socket: WebSocket;
  readonly #pending = new Map<number, PendingCall>();
  #lastId = 0;

  static connect(url: string | URL, protocols?: string | string[]): Promise<OperationClient> {
    const socket = new WebSocket(url, protocols);
    return new Promise((resolve, reject) => {
      const failed = () => reject(connectionClosed());
      socket.addEventListener("close", failed, { once: true });
      socket.addEventListener("open", () => {
        socket.removeEventListener("close", failed);
        resolve(new OperationClient(socket));
      }, { once: true });
    });
  }

  /** `socket` must be open. */
  constructor(socket: WebSocket) {
    this.#socket = socket;
    socket.addEventListener("message", (event) => this.#receive(String(event.data)));
    this.closed = new Promise((resolve) => {
      socket.addEventListener("close", () => {
        for (const id of [...this.#pending.keys()]) {
          this.#take(id)?.reject(connectionClosed());
        }
        resolve();
      }, { once: true });
    });
  }

  call<N extends OperationName>(
    name: N,
    ...[input, options]: CallArguments<N>
  ): Promise<Operations[N]["output"]> {
    return new Promise<unknown>((resolve, reject) => {
      const signal = options?.signal;
      if (signal?.aborted) {
        throw new OperationError(0, "request_cancelled", "The call was cancelled before it was sent.");
      }
      if (this.#socket.readyState !== 1) {
        throw connectionClosed();
      }
      const id = ++this.#lastId;
      const cancel = () => this.#socket.send(JSON.stringify({ id, cancel: true }));
      this.#socket.send(JSON.stringify({ id, op: name, input }));
      signal?.addEventListener("abort", cancel, { once: true });
      this.#pending.set(id, {
        resolve,
        reject,
        parts: [],
        release: () => signal?.removeEventListener("abort", cancel),
      });
    }) as Promise<Operations[N]["output"]>;
  }

  close(): void {
    this.#socket.close(1000);
  }

  #take(id: number): PendingCall | undefined {
    const call = this.#pending.get(id);
    this.#pending.delete(id);
    call?.release();
    return call;
  }

  #receive(text: string): void {
    // A piece of a long reply is a header line followed by raw text.
    const line = text.indexOf("\n");
    if (line >= 0) {
      const header = JSON.parse(text.slice(0, line)) as { id: number; part: "more" | "last" };
      const parts = this.#pending.get(header.id)?.parts;
      if (!parts) return;
      parts.push(text.slice(line + 1));
      if (header.part !== "last") return;
      text = parts.join("");
    }
    const reply = JSON.parse(text) as {
      id?: number;
      result?: unknown;
      error?: { status: number; code: string; detail: string; data?: unknown };
    };
    const failure = reply.error;
    const error = failure
      && new OperationError(failure.status, failure.code, failure.detail, failure.data);
    if (reply.id === undefined) {
      if (error) this.onnotice?.(error);
      return;
    }
    const call = this.#take(reply.id);
    if (error) call?.reject(error);
    else call?.resolve(reply.result);
  }
}

function connectionClosed(): OperationError {
  return new OperationError(0, "connection_closed", "The connection has ended. The call may or may not have run.");
}
