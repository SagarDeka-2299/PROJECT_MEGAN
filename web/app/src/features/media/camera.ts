// This browser's camera during its own call: a JPEG about once a second goes
// to vesperd (`camera_frame`), for prompts that name @camera_now or @camera_5s.
// It stops when the call ends, and never runs for a call this browser watches.

import { useSyncExternalStore } from 'react';
import { connection } from '../../lib/connection';

/** What the camera is doing. */
export interface CameraState {
  stage: 'off' | 'opening' | 'on';
  /** The live picture, for a preview (null when off). */
  stream: MediaStream | null;
}

/** Turns a video into base64 JPEG (no `data:` prefix), or null when it has no picture yet. */
export type Grab = (video: HTMLVideoElement, canvas: HTMLCanvasElement) => string | null;

/** Pictures between 256 px (the shortest side vision models take) and 640 px. */
export const grabJpeg: Grab = (video, canvas) => {
  const w = video.videoWidth;
  const h = video.videoHeight;
  if (!w || !h) return null;
  const k = Math.max(Math.min(1, 640 / Math.max(w, h)), 256 / Math.min(w, h));
  canvas.width = Math.round(w * k);
  canvas.height = Math.round(h * k);
  const g = canvas.getContext('2d');
  if (!g) return null;
  g.drawImage(video, 0, 0, canvas.width, canvas.height);
  return canvas.toDataURL('image/jpeg', 0.7).split(',')[1] || null;
};

/** Does this flow look at the camera? */
export const flowUsesCamera = (def: unknown): boolean => !!def && JSON.stringify(def).includes('@camera_');

const EVERY_MS = 1000;

/** The camera; one per app (`camera`). */
export class Camera {
  state: CameraState = { stage: 'off', stream: null };
  private listeners = new Set<() => void>();
  private video: HTMLVideoElement | null = null;
  private canvas: HTMLCanvasElement | null = null;
  private timer: ReturnType<typeof setInterval> | null = null;
  private offs: (() => void)[] = [];
  /** An own call was seen since the camera opened (so its end closes the camera). */
  private sawCall = false;
  private grab: Grab;

  constructor(grab: Grab = grabJpeg) {
    this.grab = grab;
  }

  subscribe = (l: () => void) => {
    this.listeners.add(l);
    return () => {
      this.listeners.delete(l);
    };
  };

  getState = () => this.state;

  private set(patch: Partial<CameraState>) {
    this.state = { ...this.state, ...patch };
    for (const l of this.listeners) l();
  }

  /** Ask for the camera and send its pictures while this browser's call runs. */
  async open(): Promise<void> {
    if (this.state.stage !== 'off') return;
    if (!navigator.mediaDevices?.getUserMedia) {
      connection.notify('Camera: the browser allows it only on a secure page (localhost or HTTPS)', 'error');
      return;
    }
    this.set({ stage: 'opening' });
    let stream: MediaStream;
    try {
      stream = await navigator.mediaDevices.getUserMedia({ video: { width: { ideal: 640 }, height: { ideal: 480 } }, audio: false });
    } catch (e) {
      this.set({ stage: 'off' });
      connection.notify(`Camera: ${(e as Error)?.message || 'not allowed'}. The call goes on without it`, 'error');
      return;
    }
    if ((this.state.stage as CameraState['stage']) !== 'opening') {
      // Closed while the browser asked (the call ended).
      stream.getTracks().forEach((t) => t.stop());
      return;
    }
    const video = document.createElement('video');
    video.muted = true;
    video.playsInline = true;
    video.srcObject = stream;
    video.play?.()?.catch(() => {});
    this.video = video;
    this.canvas = document.createElement('canvas');
    this.sawCall = !!connection.state.call.own;
    const close = () => this.close();
    this.offs = [connection.onFrame('call_ended', close), connection.onFrame('idle', close)];
    this.timer = setInterval(() => this.tick(), EVERY_MS);
    this.set({ stage: 'on', stream });
  }

  /** Stop the camera and its pictures. */
  close() {
    if (this.timer) clearInterval(this.timer);
    this.timer = null;
    for (const off of this.offs) off();
    this.offs = [];
    this.state.stream?.getTracks().forEach((t) => t.stop());
    if (this.video) this.video.srcObject = null;
    this.video = null;
    this.canvas = null;
    this.sawCall = false;
    if (this.state.stage !== 'off') this.set({ stage: 'off', stream: null });
  }

  /** Turn it on or off. */
  toggle() {
    if (this.state.stage === 'off') void this.open();
    else this.close();
  }

  /** One picture, only while this browser's own call runs. */
  private tick() {
    if (!connection.state.call.own) {
      // The call ended without a frame saying so (a dropped connection).
      if (this.sawCall || connection.state.status !== 'connected') this.close();
      return;
    }
    this.sawCall = true;
    if (!this.video || !this.canvas) return;
    const jpeg = this.grab(this.video, this.canvas);
    if (jpeg) connection.send({ op: 'camera_frame', jpeg_base64: jpeg });
  }
}

/** The app's camera. */
export const camera = new Camera();

/** The camera's state, for components. */
export function useCamera(): CameraState {
  return useSyncExternalStore(camera.subscribe, camera.getState, camera.getState);
}
