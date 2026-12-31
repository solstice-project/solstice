### Fixes

- A CISC machine (IMPI models and the System/38) whose console's TN5250 port is already
  taken now refuses the boot before power-on, naming the port and the chassis key, as the
  RISC machine does. It used to run to Sign On with no listener and say so only in
  `trace.log`. (#3, @dmjb)
