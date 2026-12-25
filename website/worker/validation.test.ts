import assert from "node:assert/strict";
import test from "node:test";

import {
  PAIR_CODE_TTL_MS,
  isValidDeviceId,
  isValidPairCode,
  isValidPairingUri,
} from "./validation.ts";

const hex64 = (ch: string) => ch.repeat(64);

test("pair code TTL is 3 minutes", () => {
  assert.equal(PAIR_CODE_TTL_MS, 180_000);
});

test("pair code requires exactly four ASCII digits", () => {
  assert.equal(isValidPairCode("0000"), true);
  assert.equal(isValidPairCode("1234"), true);
  assert.equal(isValidPairCode("123"), false);
  assert.equal(isValidPairCode("12345"), false);
  assert.equal(isValidPairCode("12a4"), false);
  assert.equal(isValidPairCode("１２３４"), false);
  assert.equal(isValidPairCode(1234), false);
});

test("device id requires 16-64 safe characters", () => {
  assert.equal(isValidDeviceId("0123456789abcdef"), true);
  assert.equal(isValidDeviceId("device-id_with_under"), true);
  assert.equal(isValidDeviceId("short"), false);
  assert.equal(isValidDeviceId("has space 0123456789"), false);
  assert.equal(isValidDeviceId("x".repeat(65)), false);
});

test("pairing URI validates host, port and hex fields", () => {
  const uri = `crossh-remote://192.168.1.10:42731#${hex64("a")}@${hex64("b")}`;
  assert.equal(isValidPairingUri(uri), true);
  assert.equal(isValidPairingUri(uri.replace("42731", "0")), false);
  assert.equal(isValidPairingUri(uri.replace("42731", "65536")), false);
  assert.equal(isValidPairingUri(uri.replace(hex64("a"), hex64("A"))), false);
  assert.equal(isValidPairingUri(`${uri}/extra`), false);
  assert.equal(isValidPairingUri(`crossh-remote://host name:1#${hex64("a")}@${hex64("b")}`), false);
  assert.equal(isValidPairingUri(uri.replace(hex64("b"), "b".repeat(63))), false);
  assert.equal(isValidPairingUri(null), false);
});
