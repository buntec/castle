import {useEffect, useState} from 'react';
import {writeStored} from '../storage';

export const CAMERA_KEY = 'castle-scan-camera';
export const resolutions = ['4K', '1080p', '720p', 'Default'];
const heights: Record<string, number> = {'4K': 2160, '1080p': 1080, '720p': 720};

export function constraints(
  device: string,
  resolution: string,
  mobile: boolean,
): MediaTrackConstraints {
  const height = heights[resolution];
  return {
    ...(height && {width: {ideal: (height * 16) / 9}, height: {ideal: height}}),
    ...(device ? {deviceId: {exact: device}} : mobile && {facingMode: {ideal: 'environment'}}),
  };
}

export function cameraError(error: unknown) {
  switch ((error as DOMException)?.name) {
    case 'SecurityError':
    case 'NotAllowedError':
      return 'Allow camera access in browser and system settings, then retry.';
    case 'NotFoundError':
    case 'OverconstrainedError':
      return 'Camera unavailable. Connect a camera or choose another one.';
    default:
      return 'Camera interrupted. Close other camera apps and retry.';
  }
}

// Permission prompts can outlive the dialog or a switch to another camera.
// getUserMedia cannot be aborted, so release any late stream before attaching it.
export async function openCamera(
  media: MediaDevices,
  device: string,
  resolution: string,
  mobile: boolean,
  signal: AbortSignal,
) {
  const request = (id: string) =>
    media.getUserMedia({video: constraints(id, resolution, mobile), audio: false});
  let stream: MediaStream;
  try {
    stream = await request(device);
  } catch (error) {
    // A remembered USB camera may have gone away between sessions.
    if (
      signal.aborted ||
      !device ||
      !['OverconstrainedError', 'NotFoundError'].includes((error as Error).name)
    ) {
      throw error;
    }
    stream = await request('');
  }
  const stop = () => stream.getTracks().forEach(track => track.stop());
  if (signal.aborted) {
    stop();
    return;
  }
  signal.addEventListener('abort', stop, {once: true});
  return stream;
}

type Camera = {
  stream?: MediaStream;
  error?: string;
  torch?: boolean;
};

export function useCamera(
  video: HTMLVideoElement | null,
  device: string,
  resolution: string,
  mobile: boolean,
  attempt: number,
) {
  const [camera, setCamera] = useState<Camera>({});
  const [devices, setDevices] = useState<MediaDeviceInfo[]>([]);
  useEffect(() => {
    if (!video) return;
    const media = navigator.mediaDevices;
    setCamera({});
    if (!window.isSecureContext || !media?.getUserMedia) {
      setCamera({
        error: !window.isSecureContext
          ? 'Open Castle over HTTPS or localhost to use the camera.'
          : 'Open Castle in a browser with camera support.',
      });
      return;
    }
    const session = new AbortController();
    const {signal} = session;
    const stop = () => {
      session.abort();
      video.srcObject = null;
    };
    function fail(error?: unknown) {
      if (signal.aborted) return;
      stop();
      setCamera({error: cameraError(error)});
    }
    const interrupt = () => fail();
    const pauseWhenHidden = () => {
      if (document.hidden) interrupt();
    };
    const refresh = async () => {
      const list = await media.enumerateDevices?.().catch(() => []);
      if (!signal.aborted && list)
        setDevices(list.filter((d) => d.kind === 'videoinput' && d.deviceId));
    };
    async function start(element: HTMLVideoElement) {
      const stream = await openCamera(media, device, resolution, mobile, signal);
      if (!stream || signal.aborted) return;
      const [track] = stream.getVideoTracks();
      track.addEventListener('ended', interrupt, {signal});

      element.srcObject = stream;
      await element.play();
      if (signal.aborted) return;
      track.addEventListener('mute', interrupt, {signal});
      element.addEventListener('pause', interrupt, {signal});
      if (track.readyState === 'ended' || track.muted) return interrupt();
      const caps = track.getCapabilities?.() as {torch?: boolean} | undefined;
      setCamera({stream, torch: caps?.torch});
      const id = track.getSettings().deviceId;
      if (id && device && !mobile) writeStored(CAMERA_KEY, id);
      void refresh();
    }
    document.addEventListener('visibilitychange', pauseWhenHidden, {signal});
    window.addEventListener('pagehide', interrupt, {signal});
    video.addEventListener('error', interrupt, {signal});
    media.addEventListener('devicechange', refresh, {signal});
    if (document.hidden) interrupt();
    else void start(video).catch(fail);
    return stop;
  }, [video, device, resolution, mobile, attempt]);
  return {...camera, devices};
}
