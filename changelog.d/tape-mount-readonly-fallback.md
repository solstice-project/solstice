### Fixes

- A 6382 tape image that the host will not open read-write for any reason, not only
  `EACCES`, now mounts write-protected. A GVFS or SMB share refuses with `EOPNOTSUPP` and
  stopped a D-mode IPL at the MFIOP's units. (#2, @dmjb)
