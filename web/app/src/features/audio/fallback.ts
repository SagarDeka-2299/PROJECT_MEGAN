// How a browser call's audio travels, and what to do when WebRTC does not
// work out: pure decisions (tested), acted on by BrowserCall.

export type Transport = 'webrtc' | 'websocket';

/** WebRTC when the viewer wants it, vesperd offers it and the browser can; else the WebSocket. */
export function chooseTransport(o: { prefer: boolean; offered: boolean; supported: boolean }): Transport {
  return o.prefer && o.offered && o.supported ? 'webrtc' : 'websocket';
}

/** How long the peer may take to connect before the call starts again over the WebSocket. */
export const CONNECT_TIMEOUT_MS = 8_000;
/** The offer goes once ICE gathering completes, or after this long. */
export const GATHER_TIMEOUT_MS = 1_500;

export interface Attempt {
  transport: Transport;
  /** The peer connection reached `connected` (WebRTC). */
  connected: boolean;
}

export type Signal =
  /** An `error` frame. */
  | { kind: 'error'; message: string }
  /** The peer did not connect in time. */
  | { kind: 'timeout' }
  /** The peer connection failed or closed. */
  | { kind: 'peer_failed' };

/**
 * What a signal means for the attempt: start again over the WebSocket
 * (`fallback`), end the call (`end`), or nothing (`ignore`).
 *
 * - WebRTC that never connected (an error starting with "webrtc:", the
 *   timeout, a failed peer) falls back to the WebSocket.
 * - WebRTC that was connected and then lost its audio ends the call (vesperd
 *   ends it too: it was live, so starting another would surprise the caller).
 * - Over the WebSocket, a "webrtc:" error is the previous attempt's echo.
 */
export function decide(a: Attempt, s: Signal): 'fallback' | 'end' | 'ignore' {
  const rtcError = s.kind === 'error' && /^webrtc:/i.test(s.message);
  if (a.transport === 'websocket') return rtcError || s.kind !== 'error' ? 'ignore' : 'end';
  if (s.kind === 'error' && !rtcError) return 'end';
  return a.connected ? (s.kind === 'timeout' ? 'ignore' : 'end') : 'fallback';
}

const KEY = 'vesper-webrtc';

/** The viewer's "Use WebRTC" choice (on unless turned off). */
export function readWebrtcPref(): boolean {
  try {
    return localStorage.getItem(KEY) !== '0';
  } catch {
    return true;
  }
}

export function writeWebrtcPref(on: boolean) {
  try {
    localStorage.setItem(KEY, on ? '1' : '0');
  } catch {
    /* not kept */
  }
}

/** The microphone's constraints: echo cancelled, no automatic gain, noise suppression as configured. */
export function micConstraints(noiseSuppression: boolean | undefined): MediaStreamConstraints {
  return { audio: { echoCancellation: true, autoGainControl: false, noiseSuppression: noiseSuppression ?? true, channelCount: 1 } };
}
