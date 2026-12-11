# Oxreact patches to minidumper 0.11.0

The connected Linux and Windows client sockets have kernel send and receive deadlines before handler installation. This bounds a stalled peer even if its process is still alive.
