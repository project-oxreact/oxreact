// SPDX-License-Identifier: MIT
export function connect(host, start, post, next) {
  const { encode, decode } = codec(host);
  const blob = scriptBlobs(host);
  host.workerStart = (id, url, module, name) => start(id, url, module, name, blob(url));
  host.workerPost = (id, value, transfer) => post(id, encode(value, transfer));
  host.workerTask = dispatch => {
    const packet = next();
    if (!packet) return false;
    if (packet[1] === "message") {
      try { packet[2] = decode(packet[2]); }
      catch { packet[1] = "messageerror"; packet.length = 2; }
    }
    dispatch(packet);
    return true;
  };
}
