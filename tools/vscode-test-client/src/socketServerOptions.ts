import { type ChildProcess, spawn } from 'node:child_process';
import * as net from 'node:net';
import { setTimeout as delay } from 'node:timers/promises';

// The socket adapters use the common JSON-RPC API exposed at the package root,
// which resolves in both the compiled extension and the native ESM tests.
import {
    AbstractMessageReader,
    AbstractMessageWriter,
    type DataCallback,
    type Disposable,
    type Message,
    type MessageReader,
    type MessageWriter,
} from 'vscode-jsonrpc';
import type { MessageTransports, StreamInfo } from 'vscode-languageclient/node';
import WebSocket from 'ws';

import type { ServerAddress, SocketTransport } from './serverTransport.js';

/** How long to keep retrying the connection while the server binds its port. */
const CONNECT_TIMEOUT_MS = 30_000;
const RETRY_DELAY_MS = 100;

export interface SocketSession {
    /** Passed to `LanguageClient` as its `ServerOptions`. */
    readonly serverOptions: () => Promise<StreamInfo | MessageTransports>;
    /** Stops the server this session started. */
    dispose(): void;
}

export interface SocketHost {
    spawnServer(binary: string, env: NodeJS.ProcessEnv): ChildProcess;
    connectTcp(address: ServerAddress, signal?: AbortSignal): Promise<net.Socket>;
    connectWebSocket(transport: SocketTransport, signal?: AbortSignal): Promise<WebSocket>;
    delay(ms: number, signal?: AbortSignal): Promise<void>;
    now(): number;
}

export const defaultSocketHost: SocketHost = {
    spawnServer: (binary, env) =>
        spawn(binary, [], { env, stdio: ['ignore', 'pipe', 'pipe'] }),
    connectTcp: (address, signal) =>
        new Promise((resolve, reject) => {
            signal?.throwIfAborted();
            const socket = net.createConnection({
                host: address.host,
                port: address.port,
            });
            // The net.Socket signal option retains an abort listener across
            // failed dials. Only subscribe for the lifetime of this attempt.
            const abort = () => socket.destroy(signal?.reason);
            const onError = (error: Error) => {
                signal?.removeEventListener('abort', abort);
                reject(error);
            };
            signal?.addEventListener('abort', abort, { once: true });
            socket.once('connect', () => {
                socket.setNoDelay(true);
                signal?.removeEventListener('abort', abort);
                socket.off('error', onError);
                resolve(socket);
            });
            socket.once('error', onError);
        }),
    connectWebSocket: (transport, signal) =>
        new Promise((resolve, reject) => {
            const socket = new WebSocket(
                `ws://${transport.host}:${transport.port}`,
                { signal },
            );
            socket.once('open', () => {
                socket.off('error', reject);
                resolve(socket);
            });
            socket.once('error', reject);
        }),
    delay: (ms, signal) => delay(ms, undefined, { signal }),
    now: () => Date.now(),
};

/**
 * Read one JSON-RPC envelope per WebSocket message.
 *
 * lspf's WebSocket adapter maps one envelope to one message and adds no
 * `Content-Length` header, so this reader must not reuse the stream reader that
 * `vscode-jsonrpc` applies to byte channels.
 */
class WebSocketMessageReader extends AbstractMessageReader implements MessageReader {
    private readonly socket: WebSocket;

    constructor(socket: WebSocket) {
        super();
        this.socket = socket;
    }

    listen(callback: DataCallback): Disposable {
        const onMessage = (data: WebSocket.RawData): void => {
            // The adapter accepts text and binary alike; both carry UTF-8 JSON,
            // so the frame's own opcode changes nothing here.
            const text = utf8(data);
            try {
                callback(JSON.parse(text) as Message);
            } catch (error) {
                this.fireError(error);
            }
        };
        const onClose = (): void => this.fireClose();
        const onError = (error: Error): void => this.fireError(error);

        this.socket.on('message', onMessage);
        this.socket.on('close', onClose);
        this.socket.on('error', onError);
        return {
            dispose: () => {
                this.socket.off('message', onMessage);
                this.socket.off('close', onClose);
                this.socket.off('error', onError);
            },
        };
    }
}

/**
 * Decode one WebSocket message as UTF-8.
 *
 * `RawData` is a `Buffer`, an `ArrayBuffer`, or the fragments of a message that
 * arrived split. Only the first decodes correctly through `toString()` alone:
 * the array would join its fragments with a comma and the `ArrayBuffer` would
 * stringify as its own type name, both of them producing JSON no parser
 * accepts.
 */
function utf8(data: WebSocket.RawData): string {
    if (Array.isArray(data)) {
        return Buffer.concat(data).toString('utf8');
    }
    if (Buffer.isBuffer(data)) {
        return data.toString('utf8');
    }
    return Buffer.from(data).toString('utf8');
}

/** Write one JSON-RPC envelope per WebSocket message, with no framing header. */
class WebSocketMessageWriter extends AbstractMessageWriter implements MessageWriter {
    private errorCount = 0;
    private readonly socket: WebSocket;

    constructor(socket: WebSocket) {
        super();
        this.socket = socket;
    }

    async write(message: Message): Promise<void> {
        try {
            this.socket.send(JSON.stringify(message));
            this.errorCount = 0;
        } catch (error) {
            this.errorCount++;
            this.fireError(error, message, this.errorCount);
            throw error;
        }
    }

    end(): void {
        // The engine closes on `exit`; nothing is buffered here to flush.
    }
}

/**
 * Start a transport example and connect the language client to its socket.
 *
 * The client cannot own the server's standard streams here, so it spawns the
 * process and then dials the port the process binds. Each transport example
 * binds once, accepts one client, and drops its listener, so a retry loop is
 * the only safe readiness check: a throwaway probe socket would consume the one
 * connection the server serves.
 */
export function createSocketSession(
    binary: string,
    transport: SocketTransport,
    env: NodeJS.ProcessEnv,
    onServerOutput: (line: string) => void,
    host: SocketHost = defaultSocketHost,
): SocketSession {
    let dispose: () => void = () => {};

    const serverOptions = () => new Promise<StreamInfo | MessageTransports>((resolve, reject) => {
        const server = host.spawnServer(binary, env);
        const startup = new AbortController();
        const { signal } = startup;
        const forward = (chunk: Buffer) => onServerOutput(chunk.toString());
        server.stderr?.on('data', forward);
        server.stdout?.on('data', forward);

        const stop = () => {
            dispose = () => {};
            server.stderr?.off('data', forward);
            server.stdout?.off('data', forward);
            if (server.exitCode === null && server.signalCode === null) {
                server.kill();
            }
        };
        const onExit = (code: number | null, reason: NodeJS.Signals | null) => {
            const status = code === null ? `signal ${reason}` : `code ${code}`;
            fail(new Error(`${binary} exited before connecting (${status})`));
        };
        const detach = () => {
            server.off('exit', onExit);
            // A failed spawn has no PID. Node emits its error on the next
            // tick, even if dispose() ran synchronously after serverOptions().
            if (server.pid === undefined) {
                process.nextTick(() => server.off('error', fail));
            } else {
                server.off('error', fail);
            }
        };
        const fail = (error: unknown) => {
            if (signal.aborted) return;
            detach();
            reject(error);
            startup.abort(error);
            stop();
        };
        const connected = (transports: StreamInfo | MessageTransports) => {
            detach();
            dispose = stop;
            resolve(transports);
        };
        server.once('error', fail);
        server.once('exit', onExit);
        dispose = () => fail(new Error('Socket session disposed during startup'));

        // An injected dialer may finish even after cancellation. Never hand
        // its socket to the client once the child has lost the startup race.
        const deadline = host.now() + CONNECT_TIMEOUT_MS;
        if (transport.name === 'tcp') {
            connectWithRetry(() => host.connectTcp(transport, signal), host, deadline, signal)
                .then((socket) => {
                    if (signal.aborted) socket.destroy();
                    else connected({ reader: socket, writer: socket });
                }, fail);
        } else {
            connectWithRetry(() => host.connectWebSocket(transport, signal), host, deadline, signal)
                .then((socket) => {
                    if (signal.aborted) socket.terminate();
                    else connected({
                        reader: new WebSocketMessageReader(socket),
                        writer: new WebSocketMessageWriter(socket),
                    });
                }, fail);
        }
    });

    return { serverOptions, dispose: () => dispose() };
}

/**
 * Connect the language client to a server this session did not start.
 *
 * A debugger that launches `lspf-markdown --listen` owns that process, so the
 * session never spawns or stops one. The retry loop covers the time the
 * debugger needs to build, launch, and bind the server.
 */
export function createConnectSession(
    address: ServerAddress,
    host: Pick<SocketHost, 'connectTcp' | 'delay' | 'now'> = defaultSocketHost,
): SocketSession {
    return {
        serverOptions: async () => {
            const target = `${address.host}:${address.port}`;
            const socket = await connectWithRetry(
                () => host.connectTcp(address),
                host,
                host.now() + CONNECT_TIMEOUT_MS,
            ).catch((error: unknown) => {
                throw new Error(
                    `no lspf-markdown server is listening on ${target}. Launch the ` +
                        '"Debug lspf-markdown client + server" compound, or run ' +
                        `\`lspf-markdown --listen ${target}\` first.`,
                    { cause: error },
                );
            });
            return { reader: socket, writer: socket };
        },
        dispose: () => {},
    };
}

async function connectWithRetry<T>(
    connect: () => Promise<T>,
    host: Pick<SocketHost, 'delay' | 'now'>,
    deadline: number,
    signal?: AbortSignal,
): Promise<T> {
    for (;;) {
        signal?.throwIfAborted();
        try {
            return await connect();
        } catch (error) {
            signal?.throwIfAborted();
            if (host.now() >= deadline) {
                throw error;
            }
            await host.delay(RETRY_DELAY_MS, signal);
        }
    }
}
