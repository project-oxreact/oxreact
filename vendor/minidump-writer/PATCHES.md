# Oxreact patches to minidump-writer 0.13.0

The Linux writer omits the dedicated command-line and environment streams and never opens those procfs files for collection.

The Unix serialization buffer checks the 64 MiB ceiling before growing. A sticky overflow makes a partially produced stream fail the dump before the helper publishes it.
