import { VideoCamera, VideoCameraSlash } from '@phosphor-icons/react';
import { useEffect, useRef } from 'react';
import { Button } from '../../components/ui';
import { camera, useCamera } from '../../features/media/camera';

/** Turns this browser's camera on or off for its own call, with a small preview while on. */
export function CameraToggle({ wanted }: { wanted?: boolean }) {
  const cam = useCamera();
  const on = cam.stage !== 'off';
  return (
    <span className="inline-flex items-center gap-2">
      {cam.stream && <Preview stream={cam.stream} />}
      <Button
        variant={on ? 'ink' : 'secondary'}
        icon={on ? <VideoCamera size={16} weight="fill" /> : <VideoCameraSlash size={16} />}
        aria-pressed={on}
        loading={cam.stage === 'opening'}
        onClick={() => camera.toggle()}
        title={on ? 'Stop the camera' : wanted ? 'This flow looks at the camera: VESPER sees a picture a second' : 'Let VESPER see a picture a second (for @camera_now and @camera_5s)'}
      >
        Camera
      </Button>
    </span>
  );
}

function Preview({ stream }: { stream: MediaStream }) {
  const ref = useRef<HTMLVideoElement>(null);
  useEffect(() => {
    const v = ref.current;
    if (!v) return;
    v.srcObject = stream;
    v.play?.()?.catch(() => {});
    return () => {
      v.srcObject = null;
    };
  }, [stream]);
  return <video ref={ref} muted playsInline autoPlay aria-label="Your camera" title="Your camera: VESPER sees a picture a second" className="h-9 w-12 shrink-0 rounded-lg bg-surface-2 object-cover" />;
}
