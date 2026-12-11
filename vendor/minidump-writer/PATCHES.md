# Oxreact patches to minidump-writer 0.13.0

The Linux writer omits the dedicated command-line and environment streams and never opens those procfs files for collection.
