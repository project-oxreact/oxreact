# Oxreact patches to minidumper 0.11.0

The connected Linux and Windows client sockets have kernel send and receive deadlines before handler installation. This bounds a stalled peer even if its process is still alive.

Socket and Mach acknowledgements carry the publication outcome. A negative acknowledgement, an incomplete acknowledgement and a Mach receive timeout each propagate an error to the crash callback.
