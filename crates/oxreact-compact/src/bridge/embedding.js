// SPDX-License-Identifier: MIT
// A same-task change to any containing iframe must be visible to child
// geometry, layout-generation caches and media query reads. Use the host
// of the callee even when the function is invoked by a different realm.
((host, sync) => {
  const apply = Reflect.apply;
  const refresh = width => {
    host.flushParents();
    return sync(width);
  };
  host.frameDimension = refresh;
  for (const key of ["query", "queryNumber", "layoutGeneration", "scrollOffset", "matchMedia"]) {
    const read = host[key];
    host[key] = (...args) => {
      refresh(false);
      return apply(read, host, args);
    };
  }
})
