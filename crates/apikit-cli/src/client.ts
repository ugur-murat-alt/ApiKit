type CallArguments<N extends OperationName> =
  [Operations[N]["input"]] extends [undefined]
    ? [input?: undefined, options?: CallOptions]
    : [input: Operations[N]["input"], options?: CallOptions];

export interface CallOptions {
  /** Aborting asks the server to stop. The call then ends with its reply. */
  signal?: AbortSignal;
}

// live:begin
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

// live:end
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
  // live:begin
  /** Makes the stream before the next message can arrive. */
  follow?: (reply: FollowedReply) => LiveStream<unknown, unknown>;
  // live:end
}

/** Calls operations over one open WebSocket. It does not reconnect. */
export class OperationClient {
  /** Receives errors that belong to no call. */
  onnotice: ((error: OperationError) => void) | null = null;
  /** Settles when the connection has ended. The server's reason is a code. */
  readonly closed: Promise<{ code: number; reason: string }>;
  readonly #socket: WebSocket;
  readonly #pending = new Map<number, PendingCall>();
  // live:begin
  readonly #streams = new Map<string, StreamQueue>();
  // live:end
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
        // live:begin
        for (const stream of this.#streams.values()) stream.end(connectionClosed());
        this.#streams.clear();
        // live:end
        resolve({ code, reason });
      }, { once: true });
    });
  }

  call<N extends OneReply>(
    name: N,
    ...[input, options]: CallArguments<N>
  ): Promise<Operations[N]["output"]> {
    return this.#send(name, input, options) as Promise<Operations[N]["output"]>;
  }

  // live:begin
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

  // live:end
  #send(
    name: OperationName,
    input: unknown,
    options: CallOptions | undefined,
    // live:begin
    follow?: (id: number, reply: FollowedReply) => LiveStream<unknown, unknown>,
    // live:end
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
      // live:begin
      if (follow) message.after = (options as FollowOptions | undefined)?.after;
      // live:end
      this.#socket.send(JSON.stringify(message));
      signal?.addEventListener("abort", cancel, { once: true });
      this.#pending.set(id, {
        resolve,
        reject,
        parts: [],
        release: () => signal?.removeEventListener("abort", cancel),
        // live:begin
        ...(follow && { follow: (reply: FollowedReply) => follow(id, reply) }),
        // live:end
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
      // live:begin
      stream?: string;
      seq?: number;
      after?: number;
      data?: unknown;
      end?: { code: string; detail: string };
      // live:end
      error?: { status: number; code: string; detail: string; data?: unknown; retry_after?: number };
    };
    // live:begin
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
    // live:end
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
    // live:begin
    else if (call?.follow) call.resolve(call.follow(reply.result as FollowedReply));
    // live:end
    else call?.resolve(reply.result);
  }
}

// live:begin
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

// live:end
function connectionClosed(): OperationError {
  return new OperationError(0, "connection_closed", "The connection has ended. The call may or may not have run.");
}
