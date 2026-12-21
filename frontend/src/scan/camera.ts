import {useEffect, useState} from 'react';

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
  const stop = () => stream.getTracks().forEach((track) => track.stop());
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
  permanent?: boolean;
  paused?: boolean;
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
  const [resume, setResume] = useState(0);

  // Device discovery outlives a failed stream so another camera can be
  // selected even if the browser's default camera was busy on first open.
  useEffect(() => {
    const media = navigator.mediaDevices;
    if (!video || !media?.enumerateDevices || camera.permanent) return;
    const controller = new AbortController();
    const {signal} = controller;
    const refresh = async () => {
      const list = await media.enumerateDevices().catch(() => []);
      if (!signal.aborted) setDevices(list.filter((d) => d.kind === 'videoinput' && d.deviceId));
    };
    media.addEventListener('devicechange', refresh, {signal});
    if (camera.stream || camera.error) void refresh();
    return () => controller.abort();
  }, [video, camera]);

  useEffect(() => {
    if (!video) return;
    const media = navigator.mediaDevices;
    setCamera({});
    if (!window.isSecureContext || !media?.getUserMedia) {
      setCamera({
        permanent: true,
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
    let paused = false;
    const pause = () => {
      if (signal.aborted) return;
      paused = true;
      stop();
      setCamera({paused: true});
    };
    const visibility = () => {
      if (document.hidden) pause();
      else if (paused) {
        paused = false;
        setResume((n) => n + 1);
      }
    };
    const interrupt = () => (document.hidden ? pause() : fail());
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
    }
    document.addEventListener('visibilitychange', visibility);
    window.addEventListener('pageshow', visibility);
    window.addEventListener('pagehide', pause, {signal});
    video.addEventListener('error', interrupt, {signal});
    if (document.hidden) pause();
    else void start(video).catch(fail);
    return () => {
      document.removeEventListener('visibilitychange', visibility);
      window.removeEventListener('pageshow', visibility);
      stop();
    };
  }, [video, device, resolution, mobile, attempt, resume]);
  return {...camera, devices};
}
