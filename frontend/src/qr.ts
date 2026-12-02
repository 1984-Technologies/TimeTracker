import jsQR from "jsqr";

export function readQrFrame(video: HTMLVideoElement, canvas: HTMLCanvasElement): string | null {
  if (!video.videoWidth || !video.videoHeight) return null;
  canvas.width = Math.min(video.videoWidth, 720);
  canvas.height = Math.max(1, Math.round(video.videoHeight * canvas.width / video.videoWidth));
  const context = canvas.getContext("2d", { willReadFrequently: true });
  if (!context) throw new Error("Camera image processing is unavailable.");
  context.drawImage(video, 0, 0, canvas.width, canvas.height);
  const frame = context.getImageData(0, 0, canvas.width, canvas.height);
  return jsQR(frame.data, frame.width, frame.height)?.data ?? null;
}
