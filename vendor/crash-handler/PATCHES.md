# Oxreact patches to crash-handler 0.8.1

On Linux an atomic gate records the kernel thread ID before entering the handler registration mutex and clears it after releasing that mutex. A signal interrupting its own owner takes the default disposition. A different faulting thread waits on the gate's futex until the first handler finishes publishing its dump. Both kernel operations use the existing workspace dependency rustix.
