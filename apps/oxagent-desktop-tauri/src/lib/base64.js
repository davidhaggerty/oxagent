// Base64 → bytes, for the surfaces that build a Blob from a raw-route
// payload. The gateway's raw routes answer JSON base64 so the auth token
// rides the request header instead of a URL; what the page wants is bytes.
//
// `atob` returns one character per byte, so the values are already 0–255 and
// `Uint8Array` takes them as-is.

export function base64ToBytes(base64) {
  const binary = atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) bytes[i] = binary.charCodeAt(i);
  return bytes;
}