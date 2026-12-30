### Fixes

- CISC: a machine with two twinax printers IPLs.  The console and both printers are activated
  by one request, and the workstation function wrote the third answer over the first, which
  OS/400 had not read yet: V2R3 ended the IPL in a check stop (a TI with 0302).  An inbound
  record now waits for pages the system has finished with, and more storage is asked for.  A
  snapshot taken by v0.6.0 or v0.6.1 still resumes. (#9, @dmjb)
