# Oxreact patches to minidumper 0.11.0

The connected Linux and Windows client sockets have a three-second kernel send deadline and a twelve-second receive deadline set before handler installation. The receive deadline covers both dump generation and report publication. This bounds a stalled peer even if its process is still alive.

Socket and Mach acknowledgements carry the publication outcome. A negative acknowledgement, an incomplete acknowledgement and a Mach receive timeout each propagate an error to the crash callback.

On macOS a single absolute deadline bounds Unix connection, PID registration and its acknowledgement. The helper supervisor can abandon setup when the app is closing.
