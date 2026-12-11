# Oxreact patches to crash-context 0.8.1

The Mach sender assigns a publication acknowledgement message ID. The receiver verifies that ID, the exact inline status size and the absence of complex descriptors before returning the status.
