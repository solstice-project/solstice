### Processor

- PowerPC AS: the tag test of every guest store is inlined into the store, and only a lost tag is
  a call: 1 to 3% fewer host cycles for a D IPL on an Apple M5, in a build without a profile. (#7, @dmjb)
