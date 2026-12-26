MHK read-only ramfs
===================

Files visible on this filesystem:

  /etc/motd         greeting served to every process
  /readme.txt       this file
  /bin/hello        native MHK program (ramdisk image)
  /dev/null         discards writes, reads as EOF
  /dev/tty          keyboard (read) + console (write)
  /dev/console      same as /dev/tty

Writes to regular files return EROFS: the kernel has no block device yet.
`ls` and `cat` in the shell use the Linux ABI (syscall instruction), so the
same VFS path is exercised by host-compiled glibc programs.
