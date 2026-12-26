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

/** The reply of a live operation as its caller receives it. */
export type Followed = {
  /** Why the caller could not continue where it left off. */
  reason?: Restart | null;
  /** The caller continues where it left off: nothing is missing or repeated. */
  resumed: boolean;
  /**
   * The events after this one follow. `stream:seq` is the position to resume
   * after.
   */
  seq: number;
  /** The state up to `seq`, unless the caller resumed or there is none. */
  snapshot?: Array<Lot> | null;
  /**
   * Names the stream. Its events carry the same name; a restarted server or
   * a reopened stream has another.
   */
  stream: string;
};

export type Key = {
  key: string;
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

/** Why a position could not be resumed. */
export type Restart = "stream_changed" | "too_old" | "ahead";

/** Every operation: what it takes and what it returns. */
export interface Operations {
  /** Give up a key that others may know; ends every connection made with it */
  "key.revoke": { input: undefined; output: number };
  /** Offer more than the current price */
  "lots.bid": { input: Bid; output: Lot };
  /** Every lot, then each change of price */
  "lots.follow": { input: undefined; output: Followed; events: Lot };
  /** Every lot with its current price */
  "lots.list": { input: undefined; output: Array<Lot> };
  /** Wait for a price above the given one */
  "lots.outbid": { input: Above; output: Lot };
  /** Say who is bidding, for clients that cannot send headers */
  "session.open": { input: Key; output: string };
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

/** The operations that send events after their reply. */
export type LiveOperationName = {
  [N in OperationName]: Operations[N] extends { events: unknown } ? N : never;
}[OperationName];

type Events<N extends OperationName> = Operations[N] extends { events: infer E } ? E : never;

export interface FollowOptions extends CallOptions {
  /** `position` of an earlier stream, to continue after it. */
  after?: string | undefined;
  /** Events kept until the loop takes them, 1024 unless set. More end the stream. */
  buffer?: number;
}

export interface LiveEvent<E> {
  data: E;
  seq: number;
  /** Events this one also stands for: replaced by it or joined with it. */
  skipped: number;
}

/**
 * The reply of a live operation and its events. Leaving the loop unsubscribes.
 * The loop throws an `OperationError` when the stream ends for another reason;
 * follow again with `after: stream.position` to miss nothing.
 */
export interface LiveStream<R, E> extends AsyncIterable<LiveEvent<E>> {
  readonly reply: R;
  /** The last event the loop has taken, as `after` expects it. */
  readonly position: string;
  close(): void;
}

/** A failed call. Status 0 means the connection or the stream ended, not that the operation failed. */
export class OperationError extends Error {
  readonly status: number;
  readonly code: string;
  readonly data: unknown;
  /** Seconds to wait before trying again, when the server named a time. */
  readonly retryAfter: number | undefined;

  constructor(status: number, code: string, detail: string, data?: unknown, retryAfter?: number) {
    super(detail);
    this.name = "OperationError";
    this.status = status;
    this.code = code;
    this.data = data;
    this.retryAfter = retryAfter;
  }
}

interface PendingCall {
  resolve(value: unknown): void;
  reject(error: OperationError): void;
  /** Pieces of a long reply. */
  parts: string[];
  release(): void;
  /** Makes the stream before the next message can arrive. */
  follow?: (reply: FollowedReply) => LiveStream<unknown, unknown>;
}

/** Calls operations over one open WebSocket. It does not reconnect. */
export class OperationClient {
  /** Receives errors that belong to no call. */
  onnotice: ((error: OperationError) => void) | null = null;
  /** Settles when the connection has ended. The server's reason is a code. */
  readonly closed: Promise<{ code: number; reason: string }>;
  readonly #socket: WebSocket;
  readonly #pending = new Map<number, PendingCall>();
  readonly #streams = new Map<string, StreamQueue>();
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
      socket.addEventListener("close", ({ code, reason }) => {
        for (const id of [...this.#pending.keys()]) {
          this.#take(id)?.reject(connectionClosed());
        }
        for (const stream of this.#streams.values()) stream.end(connectionClosed());
        this.#streams.clear();
        resolve({ code, reason });
      }, { once: true });
    });
  }

  call<N extends Exclude<OperationName, LiveOperationName>>(
    name: N,
    ...[input, options]: CallArguments<N>
  ): Promise<Operations[N]["output"]> {
    return this.#send(name, input, options) as Promise<Operations[N]["output"]>;
  }

  /** Follow a live operation. Its position in the stream survives this connection. */
  follow<N extends LiveOperationName>(
    name: N,
    input: Operations[N]["input"],
    options?: FollowOptions,
  ): Promise<LiveStream<Operations[N]["output"], Events<N>>> {
    return this.#send(name, input, options, (id, reply) => {
      const queue = new StreamQueue(reply, options, () => {
        this.#streams.delete(reply.stream);
        if (this.#socket.readyState === 1) {
          this.#socket.send(JSON.stringify({ id, cancel: true }));
        }
      });
      this.#streams.set(reply.stream, queue);
      return queue;
    }) as Promise<LiveStream<Operations[N]["output"], Events<N>>>;
  }

  #send(
    name: OperationName,
    input: unknown,
    options: CallOptions | undefined,
    follow?: (id: number, reply: FollowedReply) => LiveStream<unknown, unknown>,
  ): Promise<unknown> {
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
      const message: Record<string, unknown> = { id, op: name, input };
      if (follow) message.after = (options as FollowOptions | undefined)?.after;
      this.#socket.send(JSON.stringify(message));
      signal?.addEventListener("abort", cancel, { once: true });
      this.#pending.set(id, {
        resolve,
        reject,
        parts: [],
        release: () => signal?.removeEventListener("abort", cancel),
        ...(follow && { follow: (reply: FollowedReply) => follow(id, reply) }),
      });
    });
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
      stream?: string;
      seq?: number;
      after?: number;
      data?: unknown;
      end?: { code: string; detail: string };
      error?: { status: number; code: string; detail: string; data?: unknown; retry_after?: number };
    };
    if (reply.id === undefined && reply.stream !== undefined) {
      const stream = this.#streams.get(reply.stream);
      if (reply.end) {
        this.#streams.delete(reply.stream);
        stream?.end(new OperationError(0, reply.end.code, reply.end.detail));
      } else if (reply.seq !== undefined) {
        stream?.push(reply.seq, reply.after, reply.data);
      }
      return;
    }
    const failure = reply.error;
    const error = failure
      && new OperationError(
        failure.status, failure.code, failure.detail, failure.data, failure.retry_after,
      );
    if (reply.id === undefined) {
      if (error) this.onnotice?.(error);
      return;
    }
    const call = this.#take(reply.id);
    if (error) call?.reject(error);
    else if (call?.follow) call.resolve(call.follow(reply.result as FollowedReply));
    else call?.resolve(reply.result);
  }
}

interface FollowedReply {
  stream: string;
  seq: number;
}

class StreamQueue implements LiveStream<unknown, unknown> {
  readonly reply: FollowedReply;
  readonly #limit: number;
  readonly #signal: AbortSignal | undefined;
  readonly #cancel: () => void;
  #events: LiveEvent<unknown>[] = [];
  #received: number;
  #taken: number;
  /** `null` once the stream ended because this side wanted it to. */
  #end: OperationError | null | undefined;
  #wake: (() => void) | undefined;

  constructor(reply: FollowedReply, options: FollowOptions | undefined, cancel: () => void) {
    this.reply = reply;
    this.#limit = options?.buffer ?? 1024;
    this.#signal = options?.signal;
    this.#signal?.addEventListener("abort", this.close, { once: true });
    this.#cancel = cancel;
    this.#received = this.#taken = reply.seq;
  }

  get position(): string {
    return `${this.reply.stream}:${this.#taken}`;
  }

  push(seq: number, after: number | undefined, data: unknown): void {
    if (this.#end !== undefined) return;
    if (this.#events.length >= this.#limit) {
      this.#cancel();
      this.end(new OperationError(0, "consumer_too_slow", "The loop takes events slower than they arrive."));
      return;
    }
    this.#events.push({ data, seq, skipped: seq - (after ?? this.#received) - 1 });
    this.#received = seq;
    this.#wake?.();
  }

  /** What has arrived can still be taken. */
  end(error: OperationError): void {
    this.#signal?.removeEventListener("abort", this.close);
    this.#end ??= error;
    this.#wake?.();
  }

  readonly close = (): void => {
    this.#signal?.removeEventListener("abort", this.close);
    if (this.#end === undefined) this.#cancel();
    this.#end = null;
    this.#events = [];
    this.#wake?.();
  };

  async *[Symbol.asyncIterator](): AsyncGenerator<LiveEvent<unknown>, void, undefined> {
    try {
      for (;;) {
        const event = this.#events.shift();
        if (event) {
          this.#taken = event.seq;
          yield event;
        } else if (this.#end) {
          throw this.#end;
        } else if (this.#end === null) {
          return;
        } else {
          await new Promise<void>((resolve) => { this.#wake = resolve; });
        }
      }
    } finally {
      this.close();
    }
  }
}

function connectionClosed(): OperationError {
  return new OperationError(0, "connection_closed", "The connection has ended. The call may or may not have run.");
}
