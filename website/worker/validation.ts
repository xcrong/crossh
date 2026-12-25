export const PAIR_CODE_TTL_MS = 180_000;
export const MAX_BODY_BYTES = 1024;

const PAIRING_URI =
  /^crossh-remote:\/\/([^/#@:\s]+):([0-9]{1,5})#([0-9a-f]{64})@([0-9a-f]{64})$/;
const PAIR_CODE = /^[0-9]{4}$/;
const DEVICE_ID = /^[A-Za-z0-9_-]{16,64}$/;

export function isValidPairingUri(value: unknown): value is string {
  if (typeof value !== "string" || value.length > 512) {
    return false;
  }
  const match = PAIRING_URI.exec(value);
  if (!match) {
    return false;
  }
  const port = Number(match[2]);
  return port >= 1 && port <= 65535;
}

export function isValidPairCode(value: unknown): value is string {
  return typeof value === "string" && PAIR_CODE.test(value);
}

export function isValidDeviceId(value: unknown): value is string {
  return typeof value === "string" && DEVICE_ID.test(value);
}
