// SPDX-License-Identifier: MIT
// Linux controls a nested display. Windows and macOS measure the monitor
// chosen for the native window, without silently changing desktop settings.
export function displayLaunch(runtimeKind, headless, platform = process.platform) {
  const native = platform === "win32" || platform === "darwin";
  const direct = headless || native;
  return {
    direct,
    checkRefresh: native && !headless,
    // The reference accepts its usual local socket or Windows named pipe.
    // Never inherit a compact control setting when measuring the reference.
    stdio: runtimeKind === "compact" && native,
  };
}

export function nativeRefresh(log, expectedHz) {
  const matches = [...log.matchAll(/^oxreact-display ([0-9]+) mHz\r?$/gm)];
  if (matches.length !== 1) throw new Error("expected one native window refresh measurement");
  const millihertz = Number(matches[0][1]);
  if (!Number.isSafeInteger(millihertz) || millihertz < 1000 || millihertz > 1_000_000) {
    throw new Error("native window did not report a usable monitor refresh rate");
  }
  // Nominal display modes include 59.94 Hz for a 60 Hz request.
  if (expectedHz !== undefined && Math.round(millihertz / 1000) !== expectedHz) {
    throw new Error(`native monitor runs at ${millihertz} mHz, expected ${expectedHz} Hz`);
  }
  return millihertz;
}
