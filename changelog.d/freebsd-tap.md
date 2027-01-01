### Platforms

- On FreeBSD the LAN port's wire is a tap(4) interface, `[lan] tap`:

  ```toml
  [lan]
  tap = "tap0"
  ```

  The machine attaches as a user (`net.link.tap.user_open` and the device given to the user), or
  makes the interface for the run as root (`create = true`, a transient `tapN`). The link follows
  the interface's flags, and every refusal names its cause and fix. tap(4) takes the interface down
  at each close, so set `up_on_open` and keep the host's address on a bridge
  ([A network for the system](docs/running.md#a-network-for-the-system)). A V5R4 system answers the
  host's ping, Telnet and FTP over it, and `qa/packs/v4r5-lan-wire.pack` varies V4R5's 2723 line on. (#12, @dmjb)
