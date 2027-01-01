### Fixes

- PowerPC AS: a page or segment table at the top of the address space no longer overflows the
  table arithmetic, which aborted a dev build and, in a release, let the search and the
  translation cache's flush disagree on where the table lies. (#5, @dmjb)
