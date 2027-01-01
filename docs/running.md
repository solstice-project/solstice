# Running the machine

## Build

```sh
(cd crates && cargo build --release -p solstice)        # crates/target/release/solstice
export PATH="$PWD/crates/target/release:$PATH"          # or copy it where you keep programs
```

Build it with a current stable toolchain.  The crates are held to Rust 1.71 as their floor
(`cargo +1.71 check` passes), but the floor is a promise about compiling, not the compiler to
run the machine with: a binary built by 1.70 ran about 28% slower than one built by a current
stable compiler.  The program depends on no crate outside this repository but rustls (with ring)
and rustls-native-certs, for Meridian's TLS to a `wss://` snusnu concentrator; `cargo build
--release -p solstice --no-default-features` builds it without them (ring compiles C, so that
build is also the one for a host without a C compiler).

### A profile-guided build

`scripts/pgo-build.sh` builds the program with profile-guided optimisation: it builds an
instrumented copy, runs it as a training workload, and builds the program again with the profile
the runs leave.  The workload is a type D IPL from each licensed internal code disc you name (by
path or URL, as `--cdrom` takes it) to past the logo panel, on the instruction clock; `--init`
adds `solstice init` options (a model's) and `--stop` sets the step cap, for the discs after it.
One release's disc is enough, since a profile from one release speeds up the others as much:

```sh
rustup component add llvm-tools                         # its llvm-profdata, once
scripts/pgo-build.sh I_BASE_01.iso                      # crates/target/pgo/<host>/release/solstice
```

It is the same program: a landmark run with it holds the same events at the same steps as one
with `cargo build --release`.  The profile belongs to the compiler and to the source it was made
from, so make it again after either changes; `--keep` keeps it, and `--profile FILE` builds with
a kept one.  Both builds take the release profile as cargo finds it, settings such as
`CARGO_PROFILE_RELEASE_LTO` included, and a kept profile is for builds under the settings it was
made with: one made under thin link-time optimisation slows a build under fat.  The script needs
no input once started, and takes the two builds plus the training runs, a few minutes on a
desktop host.

## The releases

The machine runs OS/400 V4R4, V4R5 and V5R1 from their own install discs, V4R3 under the
experimental hardware environment only, V4R1 (the Advanced/36 release: its licensed internal code
and SSP) under it too, and V5R2's licensed internal code, by one IPL procedure ([generic-ipl.md](generic-ipl.md)); how far each is measured is in
[Releases](architecture.md#releases).  The release is not declared or selected anywhere: the
copy is placed from the load source's own LID directory, and every site the machine acts at is
derived from the copy it places, on a D IPL from the disc and on an A, B or C IPL from the
installed DASD image, and the trace's `-- HOOKS:` line and `SITE|` lines say what was found.  A
copy in which a site's rule does not find exactly one site is refused before the first
instruction, with the role and the candidates named.  The commands below are the same for
every release; where the releases differ, the step says so.  `init` declares the hardware
environment, under which V4R1, V4R3, V4R4 and V4R5 install and IPL; V5R1 and V5R2 are measured under
the simulator environment, so make their machines with `init --environment simulator`.  V5R2
needs more than 128 MB of main store: make its machine with `init --main-store 512`.

V3R6, the first PowerPC release, runs under the hardware environment on the machines of its own
day: its tables know the 4xx and 5xx models, the 9162 multifunction IOP and the 2661
workstation controller, not the 150's 6756 and 266C.  Declare a 9402-400 with processor feature
2130 over the 150's system unit, and the 400's IOP and controller in the machine's file:

```sh
solstice init v3r6 --model 400 --feature 2130 --hardware-model 150
```

```toml
[iop]
type = "9162-001"

[workstation_controller]
type = "2661-001"
```

Its install disc is `A_MF09573_01` and OS/400 is on `B2924_01`.  After the licensed internal code
install the system takes the type `init` writes (9401) without asking, and at its first IPL asks
the system password; `qa/packs/v3r6-install-400-hardware.pack` is the whole install.

The IPL types:

| type | what it IPLs |
|---|---|
| A | the A copy of the licensed internal code from the load-source disk unit |
| B | the B copy from the load-source disk unit, the copy a machine normally runs |
| C | the B copy, with type C handed to the system: it starts the interactive device exerciser in place of the dedicated service tools; its sign-on takes the dedicated service tools security officer's password ([below](#the-interactive-device-exerciser-ipl-type-c)) |
| D | the licensed internal code from the install disc, or from a SAVSYS tape in the tape unit: the alternate IPL that installs it |

**The System/38** runs CPF, the Control Program Facility (5714-SS1), release R8M0 from its
distribution tape, on the service monitor SM1 and the vertical microcode from the IBM System/38
5381 Service Library diskettes ([s38.md](s38.md)).  Its IPL is not one of these types: a boot
names the operator/service panel's rotary switches ([A System/38's boot](#a-system38s-boot)).

## A machine, and its install in three IPLs

An install is three IPLs of the same machine.  **Phase 1** installs the licensed internal code
from the first disc onto the blank disk.  **Phase 2**, the first IPL from that disk, installs
OS/400.  **Phase 3** is the installed system's own IPL, and every IPL after it is the same.
[The README](../README.md#install-os400-three-ipls) walks the install at the machine's front
panel, with `solstice pluginpanel` ([`solstice plugin`](#solstice-boot) below); here each phase
is one `boot`, the IPL named on its command line.

**Make the machine** -- a directory that holds everything it keeps between IPLs:

```sh
solstice init mymachine
```

`mymachine/` now holds the declaration (`chassis.toml`: the reference 9401-150, its console --
a 3179-2 at twinax port 0, switch setting 0, served on TN5250 port 2323 -- and its printer at 3.0;
[configuration.md](configuration.md)), its storage -- a blank DASD
image for its disk unit (`storage/dasd0.qcow2`: a 6607-050, 4062 MiB, a qcow2 image that costs the
host only what the system writes to it) and the service processor's non-volatile store
(`storage/sp-nvram.json`) -- and the cache for fetched and decompressed discs.  To give the machine a different disk, name its number and model:
`init mymachine --disk-unit 1=6717` ([Disk unit models](configuration.md#disk-unit-models)).
Without `--disk-unit`, the machine has one disk unit, unit 1, a 6607-050, and it is the load
source.

During each phase, connect a TN5250 client to `localhost:2323` to answer the system's panels.
The client's terminal type must match the display station the machine declares: `IBM-3179-2`
for the console `init` declares ([The console client](#the-console-client)).  The operator log,
`operator.log` in the session (`mymachine/sessions/<its start time>/`, linked as
`mymachine/sessions/current`), records the front panel's reference codes, the console's panels and
the stop.  Stop the machine with Ctrl-C when a phase is done: a clean stop, with every report
and the STOP block written.

**Phase 1: install the licensed internal code** (a D IPL from the install disc, keylock Manual),
then follow the usual procedure for a licensed internal code install:

```sh
solstice boot mymachine --ipl D --keyswitch M --cdrom I_BASE_01.iso
```

A system saved to tape (a SAVSYS, the first files of a GO SAVE option 21 tape) installs the
same way from its cartridge, with no disc in the drive:

```sh
solstice boot mymachine --ipl D --keyswitch M --tape SAVSYS.tap
```

When the install is complete the system is back at the menu it was started from; stop the
machine there.  A D IPL of a machine whose DASD image already carries a system is the same
command: the service tools can work with the disk unit before an install, and nothing but the
system writes to the DASD image.

**Phase 2: install OS/400** (the first IPL from the freshly installed disk: an A IPL, keylock
Manual), then follow the usual procedure for an OS/400 install.  Leave the licensed internal
code disc in the drive: this IPL reads the service tools' language file from it, once.

```sh
solstice boot mymachine --ipl A --keyswitch M --cdrom I_BASE_01.iso
```

On a machine made with `--factory-blank` the service tools ask first for the system serial
number and the unique ID.  Load each OS/400 disc when the system asks for it
([Changing the disc](#changing-the-disc)):

```sh
solstice media mymachine load B2924_01.iso
```

A disc image may be ISO 9660 or UDF; either loads the same way.

V4R5's install waits about five minutes, twice, while it looks for a tape drive, as a real
machine does.

**Phase 3: IPL the installed system**, and every IPL after it: an A IPL, keylock Normal for an
unattended IPL to the sign-on panel, or Manual for an attended one, which stops at the IPL
options panel:

```sh
solstice info mymachine
solstice boot mymachine --ipl A --keyswitch N      # or --keyswitch M
```

The DASD image is written through as the machine runs, so it is always the machine's current
disk.  To keep an installed system, copy the machine directory while the machine is stopped (a
raw image with a copy that keeps its holes, `cp -r --sparse=always`; a qcow2 image holds only
what was written); the declaration names each image relative to itself, so the copy is a
machine of its own.  To IPL a kept system, IPL a
fresh copy of it and keep the original as it is.

## The commands

```text
solstice init DIR [--chassis CHASSIS.toml] [--serial PP-SSSSS] [--unique-id HEX12 [--any-unique-id]]
                  [--factory-blank] [--factory-from TAP] [--own-code] [--mfiop-rom FILE] [--panel-rom FILE] [EDITS...] [--force]
         EDITS:   [--model M] [--feature F] [--hardware-model M] [--main-store MB] [--environment simulator|hardware]
                  [--disk-unit N=TYPE[-MODEL] ...] [--load-source N]
                  [--station P.S=TYPE-MODEL:PORT ...] [--keymap C=mac|pc|FILE ...] [--printer P.S|C.P.A[=TYPE-MODEL] ...]
                  [--ethernet TAP] [--listen A[,B...]] [--control-port N]
                  [--remove-station P.S ...] [--remove-printer P.S|C.P.A ...] [--remove-disk-unit N ...]
                  [--remove-tape] [--remove-ethernet] [--work-station-controller OU=WSC|WSCE ...]
                  [--remove-work-station-controller OU|C ...]
solstice init DIR --from PACKAGE [--force]
solstice init DIR --blank-image N
solstice info DIR | IMAGE
solstice dasd repair IMAGE [--dry-run]
solstice session DIR
solstice config [--md] | --config CHASSIS.toml
solstice config DIR [EDITS...]
solstice boot DIR --ipl A|B|C|D --keyswitch M|N [--cdrom ISO] [--tape TAP]
              [--stop N] [--terminal operator|trace] [--no-panel]
              [--log-level quiet|verbose] [--wall-clock | --no-wall-clock]
              [--trace | --no-trace]
              [--bus-trace | --no-bus-trace] [--lan-trace silent|quiet|verbose]
              [--twinax-trace silent|quiet|verbose]
              [--show-hidden-input | --no-show-hidden-input] [--snapshot-at N]
              [--debug-on-fatal]
solstice boot DIR --resume [--stop N] [--snapshot-at N] [--terminal operator|trace] [--no-panel]
              [--debug-on-fatal]
solstice plugin DIR [the flags of boot but --ipl, --keyswitch] | DIR --resume [the flags of boot --resume]
solstice pluginpanel [--boot] DIR [the flags of plugin, or with --boot of boot]
solstice panel DIR [--once | --raw | --window | --png FILE]
solstice panel DIR keylock M|N | ipl-type A|B|C|D | ipl [A|B|C|D] [--keyswitch M|N] | power on|off
                   | cpfunction 0..255
solstice media DIR [--tape] load PATH | eject | status
solstice snapshot DIR [--stop] [REASON...]
solstice snapshot DIR --delete NAME
solstice report DIR [tasks]
solstice report PACKAGE [tasks | COMMAND ...]
solstice panic DIR [REASON...]
solstice lan DIR down | up
solstice debug DIR [--json] REQUEST...
solstice dis WORD... | --file PATH [--offset N] [--count N] [--address EA] [--architected] [--impi]
```

### `solstice init`

`init` makes a machine: the directory, its `chassis.toml` (the reference 9401-150 -- one 6607-050
disk unit, a 3179-2 console at 0.0 on TN5250 port 2323 and a 3812-1 printer at 3.0 -- or the file
`--chassis` names, with the edits the flags make; its first key is the machine format,
[The machine format](configuration.md#the-machine-format)), and in `storage/` a blank DASD image of
each disk unit and the service processor's store.  A refused `init` makes nothing.  The edit flags
are `config`'s too ([below](#solstice-config)), applied in one order whatever the flags': the
removals, the machine's own values, the disk units, the LAN card, the twinax devices.

| argument | what it declares |
|---|---|
| `DIR` | the machine's directory, created.  A directory that is not empty is refused unless `--force`, which replaces the declaration, the DASD images and the service processor's store and keeps the logs and the disc cache. |
| `--chassis FILE` | the declaration to start from ([configuration.md](configuration.md)); without one, the reference 9401-150. |
| `--serial PP-SSSSS` | the system serial number the service processor keeps: the plant, then the sequence.  Without it, one chosen at random ([The machine's identity](#the-machines-identity)). |
| `--unique-id HEX12` | the system unique ID the service processor keeps: 12 hexadecimal digits, as the service tools show it.  The licensed internal code keeps only an ID that begins `0004ABFE`, or `0004AC00` to `0004AC1F`, so any other is refused.  Without it, one chosen at random.  A LAN port with no declared `[lan] mac` takes its address from it ([The LAN port](configuration.md#the-lan-port)). |
| `--any-unique-id` | keeps the `--unique-id` given even outside that range.  The system then clears it at every IPL and asks for an ID at every attended IPL. |
| `--factory-blank` | no serial number and no unique ID: the service tools ask for both at the first attended IPL after the install.  It takes neither `--serial` nor `--unique-id`. |
| `--own-code` | with `--model B10`: its cards on their own code ([Installing OS/400 V1R1 on one](impi.md)): the 2507 MFIOP runs its own program (`[mfiop] code = "own"`), and the 6140 workstation controller at card position 2 its own code, with the console as its display `2.0.0` (a plain terminal: telnet, not TN5250) and the 5225-1 printer at `2.0.1` on its cable.  Without it a B10 is declared on the stand-ins. |
| `--mfiop-rom FILE` | with `--model B10`: the 2507's ROM, an image of your own (64 KB), copied into the machine's storage (`storage/mfiop-2507.rom`) and declared `[mfiop] rom = "image"`: the card runs it in place of the emulator's stand-in.  No run needs it. |
| `--panel-rom FILE` | with `--model B10`: the control panel's firmware, an image of your own (8 KB), copied into the machine's storage (`storage/panel-b10.rom`) and declared `[mfiop] panel = "image"`: the panel's processor runs it in place of the stand-in panel.  No run needs it. |
| `--model M`, `--feature F` | the system unit's model and processor feature (`150`, `2270` unless named).  `init` gives the new machine `--model`'s machine type ([The machine's identity](#the-machines-identity)).  An 810 or 820 that passes the install's system password check by bypassing it runs on the bypass's grace period, and a machine kept long enough reaches the end of it ([The firmware environment](configuration.md#the-firmware-environment)). |
| `--hardware-model M` | the model whose system unit the hardware environment presents -- the vector object it places -- when it is not `--model`'s own (`[machine] hardware_model`; `""` = `--model`'s): `--model 820 --feature 2395 --hardware-model 150` is the 150's system unit with an 820's VPD, `--model 810 --feature 2466 --hardware-model 150` with an 810's, a 1-way feature as the machine has one processor ([The firmware environment](configuration.md#the-firmware-environment)). |
| `--environment simulator\|hardware` | the firmware environment the licensed internal code runs under ([The firmware environment](configuration.md#the-firmware-environment)): `hardware` (experimental) unless named; V5R1 and V5R2 are measured under `simulator` only, so name it for their machines.  The chassis file's word, no other spelling. |
| `--main-store MB` | main store: 64 MB steps up to 512 MB, then 128 MB steps up to 1024 MB and 256 MB steps up to 2048 MB.  The machine presents it as main-store cards of one size -- 64 MB cards up to 512 MB, then 128 MB, then 256 MB, at most eight -- and any other size is refused, naming the nearest sizes accepted.  Without it, 128 MB: two 64 MB cards. |
| `--disk-unit N=TYPE[-MODEL]` | disk unit N on the disk controller (1 to 126), one of the models configuration.md lists, by its type (`2=6718`, model 050) or its type and model (`2=6718-050`): `[disk_unit.N]` with its own DASD image `storage/dasd<N-1>.qcow2`, added, or in place of the unit of that number (which keeps its image and its load-source flag).  Each unit names its number, so the order of the flags means nothing; a number given twice is refused, and so is a flag without one (`--disk-unit 6718`), with the spelling that names it.  The disk controller follows from the set ([More than one disk unit](configuration.md#more-than-one-disk-unit)).  The reference machine's is unit 1, a 6607-050: `--disk-unit 1=6718` replaces it, `--disk-unit 2=6718` adds a unit beside it.  Each model has a minimum release (the table in configuration.md); the machine does not check it against the release it runs. |
| `--load-source N` | the load-source disk unit, by its number.  The unit that carries the flag already keeps it (the reference machine's unit 1), one unit alone is the load source, and otherwise it is required.  It is the disk an A, B or C IPL reads; a D install writes the licensed internal code to the disk the system picks (one that already carries it, else unit 1), so name the disk the code is on ([More than one disk unit](configuration.md#more-than-one-disk-unit)). |
| `--station P.S=TYPE-MODEL:PORT` | a display at twinax port P, switch setting S (`3477-FC`, `3179-2`, ...), served to a TN5250 client on PORT, in place of the device at that address.  `0.0` is the console: the reference machine's is a 3179-2 on port 2323, and `--station 0.0=...` replaces it. |
| `--station OU-UU=TYPE-MODEL:PORT` | a System/38's display station (`--model S38`): on the work station controller at transmit OU OU (hex), unit address UU (decimal, the xx of CPF's `WSCADR(xxyyzz)`), served to a TN5250 client on PORT, in place of the display at that address; a WSCE is declared at OU where none is ([The work stations](s38.md#the-work-stations)). |
| `--station C.P.A[=TYPE-MODEL]:PORT` | an A02's or F02's display (a 3179-2, a color display, unless named; `3196-A1`, `3180-2` or `5251-11`) on the cable of the 2661 twinax workstation controller at card position C (2 to 15; 4 to 15 with a LAN, whose 2617 is at 3), cable port P, station address A, drawn on a plain terminal (telnet, not TN5250) at PORT, in place of the display at that address; the 2661 is declared where none is.  At card position 2 it takes the built-in workstation function's place and `2.0.0` is the console: remove the built-in function's devices in the same command (the A02's is its console, `--remove-station 0.0`) ([The twinax workstation controller](impi.md#the-twinax-workstation-controller)). |
| `--keymap C=mac\|pc\|FILE` | how the terminals of the 2661 at card position C read their keys (`mac` unless named; a file is relative to `chassis.toml`). |
| `--printer P.S[=TYPE-MODEL]` | a printer (a 3812-1 unless named); each job it prints becomes a text file in `DIR/printers/P.S/`.  The reference machine's is at `3.0`: `--printer 3.0=TYPE-MODEL` names its model, and a `--printer` at any other address adds a printer beside it (`--printer 1.0` makes two). `--printer C.P.A=TYPE-MODEL` is a printer on the cable of a twinax controller on its own code (card position C, port P, address A): no port; it prints into `DIR/printers/C.P.A/printer.txt`, a numbered file once the printer has been idle for 30 s ([Installing OS/400 V1R1 on one](impi.md)). |
| `--ethernet TAP` | the LAN adapter and port, wired to the host's TAP interface TAP; `""` = a port with no wire ([A network for the system](#a-network-for-the-system)). |
| `--listen A[,B...]` | the IP addresses every socket of the machine binds: the stations' TN5250 listeners and the control port (`[listen] addresses`, [The listen addresses](configuration.md#the-listen-addresses)). |
| `--control-port N` | the control port's TCP port (`[listen] control_port`); 0, any free one, unless named. |
| `--remove-station P.S` | the display at P.S taken off the cable (`--remove-station 0.0`: no console). |
| `--remove-station OU-UU` | a System/38's display station at OU-UU taken off. |
| `--remove-station C.P.A` | the display at C.P.A taken off the 2661's cable; the 2661 goes with its last display. |
| `--work-station-controller OU=WSC\|WSCE` | a System/38's work station controller at transmit OU OU declared, or made the other kind with its display stations kept: the basic WSC (20 stations, at 30, 70, B0 or F0; the only one that takes a 5251-1 or 5252-1) or the WSCE (32) ([The basic WSC](s38.md#the-basic-wsc-the-5252-and-the-5251-1)). |
| `--remove-work-station-controller OU` | a System/38's work station controller at transmit OU OU taken out, with its display stations. |
| `--remove-work-station-controller C` | an A02's or F02's 2661 at card position C taken out, with its displays. |
| `--remove-printer P.S` | the printer at P.S taken off the cable (`--remove-printer 3.0`: the reference machine's); `--remove-printer C.P.A`, a twinax controller's cable printer. |
| `--remove-disk-unit N` | disk unit N taken off the disk controller; its image is left where it is. |
| `--remove-tape` | the tape controller and unit taken out. |
| `--remove-ethernet` | the LAN card taken out. |

**`init DIR --model S38`** declares a System/38 that IMPLs from its media: 8 MB of main store,
its console a 3179-2 on TN5250 port 2323, the 3430 tape unit, a work station controller (a WSCE
at OU 30) with four display stations (3179-2s at 30-00 to 30-03, on TN5250 ports 2324 to 2327), and in `storage/` an empty
`diskettes/` for the diskette magazine drive and the two 62PC drives, new: empty
`storage/62PC1.img` and `storage/62PC2.img`, made whole at the first boot (drive 1 is the load
source; without `storage/62PC2.img` the machine has one drive; an empty `storage/62PC3.img` to
`62PC6.img` adds drives 3 to 6).  The System/38 has no
service processor: `init` writes no store for it and refuses `--serial`, `--unique-id` and
`--factory-blank`.  `--main-store` takes 1 to 32 MB, and `--station 0.0=TYPE-MODEL:PORT` moves
the console ([s38.md](s38.md#declaring-one)).

While the machine runs (a `boot` or `plugin` of it holds `DIR/.lock`), `init DIR --force`,
`init DIR --from PACKAGE --force`, `init DIR --blank-image N` and `config DIR` with edits refuse
to change it, naming the running process: `init: DIR is in use (pid N): the machine cannot be
changed while it runs`.

#### The machine's identity

A customer's machine comes out of its box with its serial number and system unique ID already
set, so a machine `init` makes has them too.  `init` uses the ones `--serial` and `--unique-id`
give, and picks each one not given at random:

* the serial number: plant `10`, then five characters, each a digit or an upper-case letter
  (`10-X81WP`);
* the unique ID: `0004AC00` to `0004AC1F`, then two random bytes (`0004AC052B5D`).

The machine type beside them is `--model`'s: 9406 for an 820 or an 810, 9401 for a 150 and for
a model `init` names no type for.  The store keeps it from then on: a machine made before, or one
declared another model since, keeps the type its store holds
([The firmware environment](configuration.md#the-firmware-environment)).

License keys for the operating system and licensed programs are issued for a serial number:
with keys of your own, give `--serial` the serial number they were issued for.

`init` says what it picked, and `info` shows the identity.  With both set, neither a D install
nor any later IPL asks for them.  The licensed internal code keeps a unique ID only when its first
four bytes are `0004ABFE` or `0004AC00` to `0004AC1F`.  It clears any other ID at every IPL.
After that, an attended IPL asks for an ID again (panel 05032777), and an unattended IPL goes on
with no ID.  So `init` refuses a `--unique-id` outside that range unless `--any-unique-id` is
also given.  The licensed internal code also keeps an ID that begins `0004ABFE`, but at a later
IPL it writes the ID back as `0004AC04` with the same last two bytes.  That is why `init` never
picks a `0004ABFE` ID itself.

`--factory-blank` leaves both blank, and the service tools ask for them at the first attended
IPL after the install.  Use it to see those prompts.  It cannot leave just one of them blank:
with a unique ID and no serial number the system asks for the serial number, then clears the
ID and asks for it too.

From then on the service processor keeps every record the system writes to it
-- the serial number, type and unique ID, the counts that tie their copies together, the
load-source disk the licensed internal code was installed on -- and the next power-on hands them
back, as a real service processor does.

**`init DIR --blank-image N`** makes disk unit N's DASD image again, blank, where the declaration
names it -- the remedy `boot` names when a unit's image is missing.  It touches nothing else in
DIR and refuses an image that exists.

**`init DIR --from PACKAGE`** makes a machine directory from a snapshot or a problem package
([Snapshots](#snapshots-and-problem-packages)).

### `solstice info`

`info DIR` reads the machine without booting it: the declaration in one line; each disk unit,
its DASD image's size, the bytes it takes on the host, its format (qcow2 or raw) and a qcow2
image's snapshots with the bytes they pin (what they hold that the disk as it stands does not),
whether it is formatted, whether the
licensed internal code has initialized it (the initialization record at sector 0), the machine
initialization status record the licensed internal code keeps on the load source -- when it was
written, the copy of the licensed internal code the IPL that wrote it used, the keylock, the
system name and the language feature -- and whether a running machine holds the image; the
service processor's store; the twinax stations and printers; the tape unit; the LAN port and
its address; the discs in the cache; and the last run's STOP line.  `info IMAGE` reads a DASD
image file alone.  A CISC machine's unit is named from the size by both machines' tables (a size
the two share names both, `6607-050, 6607-030`), and in place of the formatting and the status
record, which a CISC unit has not, its DASD unit descriptor at sector 0x20 is read; on the load
source, the segment directory and the install table after it.  `info DIR --json` says the same as one JSON object; each of its
`declaration.disk_units` carries `format` (`"qcow2"` or `"raw"`), `dirty` (a qcow2 image left
mid-update, refused to write until it is repaired: [`solstice dasd repair`](#solstice-dasd-repair)), `snapshots` (each one's `id`,
`name` and `taken`, seconds since the epoch; `[]` for a raw image), `pinned` (bytes) and
`without_package` (the `snapshots` the table keeps with no package in `storage/snapshots/`, by
name, and the bytes only they pin, `pinned`), each `null` for an image that is not there;
`pinned` and `without_package` are `null` for a raw image too, which keeps no snapshot table.
A qcow2 image whose table keeps entries with no package gets a `WARNING` line in `info`'s text.
MiB counts of what snapshots pin round up: a cluster is never 0 MiB.

### `solstice dasd repair`

A qcow2 DASD image carries a dirty bit.  Each change to the image's tables or reference counts
-- a guest write that allocates, copies or releases a cluster, a snapshot made, applied or
deleted, the disk grown or emptied -- sets it before its first write and clears it at its end,
once the counts are written: two writes of the header for the change, and none for a guest write
into a cluster the image already holds.  So a running machine's image reads as clean between
changes, and a run killed between two leaves it clean; one killed in the middle of a change, or a
change that failed part way (a write error: the bit then stays set until the image is repaired),
leaves it marked dirty.  Such an image may count clusters that nothing uses, or, written by
another program (QEMU's lazy refcounts), count some short; it is still read (`info`, a
snapshot's export), but a boot, and any other open to write it, refuses it, writing nothing,
naming the image and the choices:

- `solstice dasd repair IMAGE` rebuilds the image's reference counts from its tables -- the
  header, the refcount table and its blocks, the active and every snapshot's L1 and L2 tables,
  the snapshot table, the persistent bitmaps while they are valid -- releases the clusters
  nothing uses, sets the COPIED flags the counts call for, clears the dirty bit, and says in one
  line what it changed.  A refcount block on a cluster the guest's data (or a table) uses too
  is moved to a cluster of its own, the data kept.  The image is checked first, to read only:
  `--dry-run` says what the repair would change, and an image with nothing to repair is left
  as it is (its modification time too).  A running machine holds the image's lock, and the
  repair is refused while it does; a lock a run that ended left behind is taken over, and the
  repair says so.  A refused repair exits 1.
- `qemu-img check -r all IMAGE` does the same.  QEMU itself, opening a dirty image to write,
  repairs it without a word; a plain `qemu-img check IMAGE` (no `-r`) of one this machine left
  dirty exits 2 and reports the leaked clusters and the COPIED flags as errors, though no
  cluster in use is counted short.
- Or the disk is not kept: a snapshot is resumed in its place, `solstice init DIR --from PACKAGE`
  ([Snapshots](#snapshots-and-problem-packages)).

`info` shows a dirty image with the same choices.  An image marked corrupt is refused whether it
is read or written (`qemu-img check -r all` repairs it).

The dirty bit covers a run that is killed, not a host that crashes or loses power: of the
writes made since the image was last synced, any may have reached the disk and any not, the
bit's own among them.  A table can then name a cluster whose count never arrived, under a
header that says the image is whole.  So an open to write does not take a clean header at its
word: it checks the counts against the tables first, and an image that counts a cluster in use
short, or flags as its own a cluster a snapshot shares, is refused as a dirty one is, writing
nothing, with the same choices (the refusal says the image is not marked dirty, and how many
clusters it found).  Written as it was, such an image would give a cluster in use out again.
Clusters counted more than they are used are leaks, and do not refuse the image.  The check
reads the tables the open reads anyway.  `info` does not make it: it shows the bit alone.

### `solstice session`

`session DIR` prints the directory of the machine's current session -- the run in progress, else
the last one -- as an absolute path on one line, for a script or a shell to find the run's files
in ([The machine directory](#the-machine-directory)).  A directory with no machine, or a machine
with no session yet, is refused with exit status 2.

```sh
tail -f "$(solstice session mymachine)/operator.log"
```

### `solstice config`

`config` prints the schema (every table and key, its default and its meaning; `--md` as the
table in [configuration.md](configuration.md#the-schema)).  `config --config FILE` validates a
chassis file and writes it back as it declares.

`config DIR` prints the machine's declaration, validated, as it reads.  `config DIR` with edit
flags -- `init`'s, [above](#solstice-init) -- changes the declaration of a machine that is not
running, and says what changed: the lines of `chassis.toml` taken out (`-`) and put in (`+`), a
blank DASD image made for each disk unit added, and the image of each unit taken off, left where
it is.  The new declaration is validated before anything is written, and replaces the old one
whole.  A disk unit whose image exists keeps its type, which is its image's size: take it off and
declare it again.  The serial number, the unique ID and `--chassis` are `init`'s alone.

```sh
solstice config mymachine --station 1.0=3477-FC:2324 --disk-unit 2=6718
solstice config mymachine --listen 127.0.0.1,::1 --control-port 9600
solstice config mymachine --remove-printer 3.0
```

### `solstice boot`

| flag | what it declares |
|---|---|
| `DIR` | the machine `init` made, named first, before every flag.  Its declaration and its DASD images come from the directory, and every file the run writes goes into it.  A directory with no declaration, or a disk unit whose image is missing, is refused, naming the unit. |
| `--ipl A\|B\|C\|D` | the front-panel IPL type.  D reads the licensed internal code from the install disc (`--cdrom`) or from the SAVSYS tape in the tape unit (`--tape`); A and B read the A or B copy from the load-source disk unit, where the load source's own LID directory keeps it, and a disc in the drive is media for the system to read.  A copy (and a D IPL's objects) is started only when it agrees with the description it carries of itself: the side its nucleus block names is the side placed, and every placed object's segment is one its blocks name; one that disagrees is refused before the first instruction.  A copy is started only when it is one image: its vector page names a hypervisor area, and the IPL parameter block and system VPD that area names, inside one placed object.  A copy that is not is refused before the first instruction; the STOP says what the copy's chain holds and whether the other copy on the DASD image is one image, and, when it is, names the IPL that starts it.  The trace's `LOADSRC|` lines say which copy was placed and why.  C is the service IPL: the B copy from the load-source disk unit (the copy a machine normally runs; A is the spare), with type C in the IPL parameter block, so the system starts the interactive device exerciser in place of the dedicated service tools; its sign-on takes the dedicated service tools security officer's password from the disk ([below](#the-interactive-device-exerciser-ipl-type-c)). |
| `--keyswitch M\|N\|A\|S` | the keylock.  **M**anual: the attended IPL, which stops at the panels an operator answers.  **N**ormal: unattended, the system IPLs to Sign On by itself.  **A**uto and **S**ecure: the panel's automatic and secure positions, presented to the system as it defines them. |
| `--cdrom ISO` | the disc in the optical drive at power-on: `.iso` or `.udf` (ISO 9660 or UDF), plain or compressed as `.bz2` or `.gz`, by path or by URL (`http://` or `https://`).  A disc named by URL is fetched once, by the host's `curl`, into the machine's cache (`cache/media/<sha256 of the URL>-<file name>`), where a later boot finds it.  A compressed disc is decompressed once, by the host's `bzip2` or `gzip`, into the same cache (`cache/media/<sha256>.iso`, or `.udf` for a UDF disc); the file you name is only read. |
| `--tape TAP` | the cartridge in the tape unit at power-on: a SIMH-format tape image (`.tap`), or an AWSTAPE one (`.aws`: the name decides), for a machine that declares a tape unit, by path or by URL.  The unit writes through to the file; a file you cannot write is a write-protected cartridge.  A cartridge named by URL is fetched once into the machine's cache, as a disc is, and is write-protected: the copy stays what the URL served. |
| `--stop N` | stop after N instructions (default: no limit). |
| `--terminal operator\|trace` | what the terminal shows: the operator log (default) or every line. |
| `--no-panel` | open no front panel window.  By default the window opens whenever a display is reachable (on Linux and FreeBSD, `DISPLAY` or `WAYLAND_DISPLAY` set; on Windows and macOS, always; never on AIX and IBM i, where the panel is the terminal's); the panel is served on the control port (named in `control.port` in the session) either way. |
| `--log-level quiet\|verbose` | the logs' volume (`[log] level`). |
| `--no-wall-clock` | operator log lines without the local date and time (`[log] wall_clock = false`); `--wall-clock` puts it back. |
| `--trace` | `trace.log` takes the run's trace lines (`[log] trace = true`).  Tracing is opt-in: by default, and with `--no-trace`, `trace.log` holds only a line saying it is off, then the stop's dump and STOP block, written as the run ends. |
| `--bus-trace` | a trace line per I/O command the bus answers (`[log] bus_trace`); `--no-bus-trace` takes it away. |
| `--lan-trace silent\|quiet\|verbose` | how many of the LAN port's per-frame trace lines are written (`[log] lan_trace`). |
| `--twinax-trace silent\|quiet\|verbose` | IMPI: how many of the twinax line's per-poll trace lines are written (`[log] twinax_trace`). |
| `--show-hidden-input` | the operator log writes what is typed into a nondisplay field, such as the password on the sign-on panel (`[log] show_hidden_input = true`).  By default the operator's event shows `**MASKED**` in its place -- on the terminal, in `operator.log`, in `events.jsonl` and on the trace's `»` line -- so the operator log can be shared or pasted.  Only that narration is masked: the trace's `CONSOLE|` and `WS|` hex dumps keep the typed bytes, and so does the terminal under `--terminal trace`. |
| `--snapshot-at N` | take a snapshot at the first crossing at or past instruction N, then stop. |
| `--debug-on-fatal` | a fatal stop holds the machine where it stopped, for a postmortem, instead of ending the run, on the CISC and the PowerPC AS machine (`[debug] on_fatal = "debugger"`, [debugger.md](debugger.md#a-postmortem-at-a-fatal-stop)). |

#### A System/38's boot

An `s38` machine's `--ipl` names its operator/service panel's two rotary switches, left then
right, as two hex digits, and `M` when the maintenance mode switch is on: `--ipl 20M` is the
alternate IMPL from the Service Library diskette in slot M1.1 with SM1's CE menus,
`--ipl 52` the IMPL from the disk and the alternate IPL from the diskette in slot M1.1 (the CPF
install), `--ipl 50` the IMPL and the normal IPL from the disk ([The IPL: the rotary
switches](s38.md#the-ipl-the-rotary-switches)).  `--keyswitch` is refused: the System/38 has no
keylock.  `--tape TAP` is the cartridge in the 3430; `--cdrom` is refused.  `plugin` (and
`pluginpanel`) stands an `s38` by with its rotary switches at 0 Normal, named at the panel
before Power On, and takes no `--ipl` ([The operator/service panel](s38.md#the-operatorservice-panel)).
The diskettes are the ones in `storage/diskettes/`:
`solstice media DIR --diskette load M1 DIR/M1` (and `M2`) fills it before a boot, converting an
ImageDisk file to its raw image so the system's writes are kept, and changes the drive while the
machine runs ([Changing diskettes](s38.md#changing-diskettes)).

A `[log]` flag sets the same key the declaration does, for that boot only; the configuration
banner says so.  The debugger is the declaration's alone: its `[debug]` table names the
endpoints and what a client may do, and no flag does ([debugger.md](debugger.md)).  The IPL type, the keylock and the media are the boot's alone: the declaration
never names them.

**One boot can be more than one IPL.**  When the system asks the service processor for an IPL --
a power-down with a restart, or the IPL a licensed internal code install ends with -- the
processor's power is cycled and the next IPL starts in the same run: the same session
and logs, the same TN5250 listeners (a client stays connected and shows "System not available"
in between), the same front panel.  The next IPL takes the IPL type the system wrote to the
service processor (this IPL's type when it wrote none), the keylock where it stands, and the
disc and cartridge the drives hold at that moment.  The operator log marks it (`IPL 2: type A,
keylock normal -- ...`), the run's configuration banner is written again, and the instruction
count starts again at zero, so `--stop N` counts each IPL's own instructions.  Observers and
`--snapshot-at` belong to the first IPL.  A power-down without a restart ends the run, as before.

`solstice panel DIR power off`, with the keylock in manual, removes the processor's
power where it stands -- no shutdown is performed -- and the run ends.  SIGINT or SIGTERM ends a run
as ever, and so does a `stop` asked on the control port ([control.md](control.md)).

**`solstice plugin`** applies power to the machine and starts no IPL: the machine stands by.  It
takes the flags of `boot` but `--ipl` and `--keyswitch`.  The service processor is up, so the control panel and
the drives answer as ever (`solstice panel ... keylock`, `ipl-type`, `solstice media ... load`,
`eject`); the TN5250 listeners take clients, which show "System not available"; the front panel's
state reads `STANDBY`.  The control panel's selections -- the IPL type and the keylock -- are the
service processor's, kept in its store (`DIR/storage/sp-nvram.json`) across power-offs and runs, as an
operator at the panel, the system (PWRDWNSYS writes the IPL type the next IPL takes) or a boot last
set them; `init` leaves them as a new machine's stand, type D in manual.  `plugin` begins with
them and names neither: they are changed at the panel (`solstice panel DIR ipl-type B`,
`keylock N`, or the panel's keys and buttons).  `boot` names both, always, and they override what
the store keeps.  `--cdrom` and `--tape` say what the drives hold; a run's media are not kept for
the next.  The panel and the drives can be changed before the power is turned on, so a type D IPL
may be named with the drive still empty.  `solstice panel DIR power on`
starts an IPL of the type the panel holds, with the keylock where it stands and the media the
drives hold (`IPL 1: type B, keylock normal -- the control panel's power on`); the observers and
`--snapshot-at` are the first IPL's.  A power-down without a restart -- the system's, or the
panel's `power off` -- returns the machine to standby instead of ending the run, and the next
`power on` starts the next IPL of the same run.  A power-on the machine cannot perform (a type D
IPL with both drives empty) is refused: the reason is in the operator log and on the front panel
as `NOTICE`, in the machine's own words -- it is not a system reference code -- and the machine
stays in standby.  Function 03 needs the processor's power on.  SIGINT or SIGTERM ends a run in
standby.  `plugin DIR --resume` stands by too, and its first power-on resumes the snapshot
`init --from` left ([Snapshots](#snapshots-and-problem-packages)) instead of starting an IPL: the
panel's selections and the drives are then the state's, so until that power-on the panel's
keylock, IPL type and function 03 and the drives' load and eject are refused, saying why.  A
debugger client that attaches with a pause in standby holds the resumed machine at the
instruction the snapshot stood at ([A resumed machine](debugger.md#a-resumed-machine)). The CISC
machine stands by the same way: each power-on starts a fresh IPL of the type the panel holds, A or
B from the load-source disk unit or D from the cartridge in the tape unit (a type C, or a type D
with the tape unit empty, is refused and the machine stays in standby), and the system's power-off
returns it to standby ([impi.md](impi.md#running-one)).

**`solstice pluginpanel`** is `plugin` with the front panel in its terminal: the process is the
machine and the terminal is its panel, so no second terminal is needed for `solstice panel`.  It
takes the flags of `plugin`; with `--boot` it takes the flags of `boot` and starts the IPL they
name as soon as power is applied (`pluginpanel --boot DIR --ipl A --keyswitch N`), for
a script that wants the machine up with its panel in front of it.  Either way a power-down
without a restart (PWRDWNSYS, the panel's power off) returns the machine to standby, as
`plugin`'s does: the run is the panel's until the panel is quit.  The
operator log goes only to the session's `operator.log` (`tail -f DIR/sessions/current/operator.log`
in another terminal to follow it).
Quitting the panel (`q` or Ctrl-C, then `y`; in standby `q` alone, the processor having no
power) stops the machine cleanly and leaves once the STOP block is written; a run that ends by itself leaves its last frame up, ENDED, until `q`.  A
SIGINT or SIGTERM sent to the process stops the machine as ever.  With no terminal (stdout or
stdin redirected) it runs the same, its log on stdout.

### `solstice panel`, `media`, `lan`, `debug`, `dis`

`debug` asks a running machine's debugger one request ([debugger.md](debugger.md)).
`lan DIR down` pulls the LAN port's cable out of its wire and `lan DIR up` plugs it back in: the
port finds the link down, and the system the line failed, as when the host's interface goes down
-- with no root on the host ([the `link` request](control.md#the-requests)).
`panel` draws the front panel of the machine running in a directory ([The front
panel](#the-front-panel)), or selects a control-panel function on the CISC machine ([Restore LIC on the
A02](#restore-lic-on-the-a02-cisc)).  `media` changes the disc or the cartridge of a running
machine ([Changing the disc](#changing-the-disc)), and a System/38's magazines and I/O-slot
diskettes, running or stopped (either way kept in `storage/diskettes.json` for the next boot;
[Changing diskettes](s38.md#changing-diskettes)):

```sh
solstice media DIR --diskette load M2 MAGAZINE/       # magazine 1 or 2: a directory of .imd files
solstice media DIR --diskette load M1 aipl.imd        # or one diskette, alone in the magazine's slot 1
solstice media DIR --diskette load M2.3 SLV2C.imd     # one slot of a magazine
solstice media DIR --diskette load S1 diskette.imd    # I/O slot 1, 2 or 3: one diskette
solstice media DIR --diskette eject M2
solstice media DIR status                             # what every drive holds
```

`media mk-s38-aipl-floppy TAPE.tap|TAPE.aws OUT.imd` makes a System/38's AIPL floppy, the installation
diskette the CPF install starts from, out of the CPF distribution tape, with no machine ([The media](s38.md#the-media)).
`media mk-blank-diskette FORMAT OUT.imd` makes a blank System/38 diskette, never initialized,
in format `1`, `2d-256`, `2d-512` or `2d-1k` ([Diskettes are ImageDisk files](s38.md#diskettes-are-imagedisk-files)).
`media mk-text-tape OUT.tap|OUT.aws` writes a composed test reel, with no machine: a
standard-labeled file `TEXT` of three 80-byte text records on volume `SOLTXT`, in SIMH or
AWSTAPE form by the name; it is what the QA runner's `media NAME = built text-tape` makes, and
a reel to try a guest's tape commands on (`DSPTAP`, `CPYF` from a tape file).  `dis` decodes PowerPC AS instruction words with the
processor's own decoder, or with `--impi` IMPI instructions (the CISC machines'): words given in
hex, or the words of a file (`--file`, from `--offset`, `--count` of them):

```sh
solstice dis 7c0802a6 38210010 4e800020
```

## The interactive device exerciser (IPL type C)

```
solstice boot mymachine --ipl C --keyswitch M --no-panel      # or --keyswitch N
```

An IPL type C places the B copy of the licensed internal code from the load-source disk unit,
as `--ipl B` does, and hands the system type C in its IPL parameter block.  The system alone
acts on it: early in the IPL it starts the interactive device exerciser in place of the
dedicated service tools (reference code `C6004028` where an A or B IPL posts `C6004029`), the
exerciser posts `C500C901` to `C500C9F0`, and the console shows its sign-on panel, with either
keylock position.  It signs on with the dedicated service tools security officer's password the
disk holds; the machine keeps no password of its own.  The password field is nondisplay, so the
operator log masks what is typed into it (`--show-hidden-input` above).

The exerciser chooses its console by the environment mode: in the simulator-firmware mode the
machine presents, it would build a simulator console whose display calls the image leaves
unbound.  The environment set answers that one test with the hardware mode's value, so the
exerciser takes the twinax console ([the environment set](architecture.md#the-environment-set));
the trace's `SITE| ide.console_choice` line says where.  The A copy is the spare: type C does
not place it.

## The machine directory

The directory `init` makes is the virtual machine: its declaration and its storage, which
outlive every run.  Each run of it -- from `boot` or `plugin` until the process ends -- is a
**session**, written into a directory of its own, `sessions/<its start time>/`, from the start.

| file | whose | what it holds |
|---|---|---|
| `chassis.toml` | the machine's | the machine's declaration (`init`); a boot reads it and never rewrites it.  Its first key, `format`, is the machine format: the declaration's schema and this directory's layout together, which a program refuses unless it is its own ([The machine format](configuration.md#the-machine-format)). |
| `storage/` | the machine's | what the hardware stores: the six below. |
| `storage/dasd0.qcow2` | the machine's | the load-source disk unit's DASD image (`init`; qcow2, [The DASD image's file](configuration.md#the-dasd-images-file)), written through as the machine runs; a further disk unit's is `dasd1.qcow2`, `dasd2.qcow2`, ...; beside each, its generation (`dasd0.qcow2.gen`, [Snapshots](#snapshots-and-problem-packages)). |
| `storage/62PC1.img` to `storage/62PC6.img` | the machine's | a System/38's 62PC disk drives, 1 (the load source) to 6 ([s38.md](s38.md#declaring-one)). |
| `storage/diskettes.json` | the machine's | a System/38's 72MD diskette drive: each place (`M1.1`-`M2.10`, `S1`-`S3`) and the ImageDisk file its diskette is, as `solstice media DIR --diskette` changes it. |
| `storage/diskettes/` | the machine's | a System/38's diskettes kept with the machine, made empty by `init`; the QA runner's copies in `M1/` and `M2/` (each named for its slot, `03-SLV1C.imd`) and `S1/`-`S3/`, which `solstice media DIR --diskette load M1 DIR/storage/diskettes/M1` loads again. |
| `storage/sp-nvram.json` | the machine's | the service processor's non-volatile store: the records the system writes to it (serial number, machine type, unique ID, load-source disk, the system unit's VPD), kept as each is written, the control panel's IPL type and keylock (`init` leaves them type D, manual; `plugin` begins with them), and the battery clock's offset from the host's clock as the system last set it (IPL Options, CHGSYSVAL QTIME), which the next run's IPL anchors on; every set is a `SERVICE PROCESSOR: battery clock set by the system` line in the operator's log. |
| `cache/` | the machine's | what is derived from the media (discs and cartridges fetched by URL, decompressed discs, function-name tables); it survives from session to session. |
| `storage/snapshots/` | the machine's | the snapshots taken of this machine. |
| `storage/resume.state`, `storage/resume.json` | the machine's | the state and manifest `init --from` unpacks, which `boot --resume` begins from. |
| `printers/P.S/` | the machine's | each job the printer at P.S printed. |
| `.lock` | the machine's | held while a session runs, naming its process. |
| `sessions/<stamp>/` | a session's | one run of the machine; `<stamp>` is the time it started (`2026-10-10T18-10-22`; `-2`, `-3` after it for a second session within the same second).  It holds the files below. |
| `sessions/current` | | the session in progress, else the last one: what `panel`, `media`, `snapshot`, `panic` and `info` find the control port through.  On Linux, FreeBSD, macOS and AIX it is a link, and from a shell `DIR/sessions/current/operator.log` is always the current log.  On Windows it is a file whose one line is the session's name (`2026-10-10T18-10-22`), as git's `HEAD` is a file naming its branch: a link there needs a right a user mostly lacks, and a file is read and replaced the same way on every host.  There, `DIR\sessions\<that name>\operator.log` is the log.  The paths through `sessions/current/` this guide gives are a Unix host's. |
| `operator.log` | a session's | the operator's view: the run header, one line per event (SRC, CONSOLE, OPERATOR, TWINAX, PRINTER, LAN, RUN), and the STOP block last.  The terminal shows it too.  An event's line begins with the local date and time of the event, the seconds since the run started and the instruction count (below). |
| `trace.log` | a session's | everything the machine and its devices print, the events interleaved (prefixed `»`), the end-of-run reports, and the STOP block last.  Only with `[log] trace = true` or `--trace`: tracing is opt-in, and by default the file holds only a line saying it is off, then the stop's dump and the STOP block as the run ends. |
| `events.jsonl` | a session's | the events, one JSON object per line: the seconds since the run started (`wall`), the instruction count (`step`), the kind, the text, the source. |
| `config` | a session's | the configuration banner: the machine as this session read it. |
| `media.current` | a session's | what the drives hold. |
| `control.port` | a session's | while the machine runs: the address and TCP port of its control port, a line per `[listen]` address (`127.0.0.1:40123`), for `solstice panel`, `media`, `snapshot` and `panic` and any client of [the control protocol](control.md). |
| `gdb.port`, `debug.port`, `debug.token` | a session's | while a run whose `[debug]` table names a debugger endpoint lasts: the GDB endpoint's address, the native endpoint's, and its token, each mode 0600 ([debugger.md](debugger.md#where-a-client-finds-the-endpoints)). |
| `window.log` | a session's | what the front panel's window the run opened said (GTK's warnings among it). |
| `stop.state`, `stop.json` | a session's | the machine's state at its stop, with `[log] keep_state_at_stop`. |
| `panic/` | a session's | the problem packages taken of this session. |

An event's line in the operator log (and in the trace, after `»`):

```
[2026-09-27T14:03:07   12.4s    21.42M] SRC      fn11 C6004300  [front panel]
```

The local date and time of the event, ISO 8601 to the second, so lines sort by time across
midnight and across runs; the seconds since the run started; the instruction count in millions;
the kind; the text.  `[log] wall_clock = false` (or `boot --no-wall-clock`) drops the date
and time, and the line begins at the elapsed seconds: `[  12.4s    21.42M] SRC      ...`.

Nothing is moved when a new session starts: each session's files stay where they were written,
a run killed outright among them, and `sessions/current` moves to the new one.  The
declaration, the DASD images, the service processor's store and the cache are the machine's
and are never a session's.  One run per machine directory at a time: a running machine holds
`.lock` and locks its DASD images: each by a lock file beside the image's canonical path
(`NAME.lock`, naming the process) and by the host's lock on the file itself, so the same image
reached by another name -- a symbolic or hard link, another mount -- is refused while a run
holds it.

## The configuration banner

Every run begins its trace with a `CONFIG|` block, also written to the session's `config`: the command
line, the working directory, the disc in the drive (with the file it was decompressed from), the
declaration's file and digest, every key of the declaration with its value and how it got it
(`declared`, `default`, or the boot flag that set it for this boot), the boot's own choices (the
IPL type, the keylock, the device the IPL reads, the media), the environment set the machine
arms, the bus topology unit by unit with the keys derived for it, every declared patch and every
observer's arms.  A run's banner is enough to run the same machine again.

## The STOP block

Every run ends with one: the stop's class and reason, the instruction count and wall time, the
last SRC, the last console panel, and the exit status.  The classes and their exit statuses:
CAP 0 (the `--stop` cap), OPERATOR 3 (Ctrl-C / SIGTERM, a `stop` on the control port, a clean stop), GUEST 4 (the system
halted or powered the machine off), EMULATOR 5 (the machine could not go on: an instruction the
processor does not implement, a request the bus cannot identify), HANG 6 (no progress).

## Changing the disc

```sh
solstice media mymachine load B2924_01.iso    # or .iso.bz2 / .iso.gz, or a URL
solstice media mymachine eject
solstice media mymachine status
```

The command asks the running machine on its control port and prints the machine's answer: the
OPERATOR line that records the change, or why it was refused, with exit status 1.  The machine
resolves what is named on its own host -- a path made absolute by the command, or a URL it
fetches -- and applies the change however idle the system is: the optical unit reports media
present (or not) and its new size, and the bus reports the unit's resource as altered, so the
system reads the new volume.  A disc loaded shows the drive empty to its next status report and
in to any other command, so a system that polls the drive's status sees the change within one
poll.  `status` reads `media.current` in the session.

## Changing the tape

A machine that declares a tape unit (the reference machine does; `--remove-tape` takes it out)
has a cartridge the same command changes:

```sh
solstice media mymachine --tape load savsys.tap   # or a URL
solstice media mymachine --tape eject
```

The image is a SIMH-format tape (`.tap`): the container OS/400 save tapes are kept in, a
standard-labeled volume of variable-length blocks and tape marks.  An image named `.aws` is an
AWSTAPE tape instead (the P/390's container, the one Hercules keeps tapes in), read and written
in that form; the name decides, and a blank file takes the form its name gives.  A save the
system writes goes into the file block for block; a file you cannot write is a write-protected
cartridge.  The
front panel's LOAD TAPE, SCRATCH and UNLOAD buttons do the same, and `status` shows both drives.

A disc or a cartridge may be named by URL (`http://` or `https://`) wherever a path is taken:
`--cdrom`, `--tape` and `media load`.  The host's `curl` fetches it once into the machine's
cache, where a later boot or load finds it, so a machine can be installed from media served
over the network without a copy of its own.  The fetched copy is read-only: a cartridge named
by URL is a write-protected cartridge.  The repository carries no media and no address of any;
the URL lives in the command line, or in whatever runs it.

## Restore LIC on the A02 (CISC)

The 9402 A02 ([The CISC machine](configuration.md#the-cisc-machine-a-9402-a02)) restores OS/400
V3R2's licensed internal code from its install tape onto its load-source disk, then IPLs from
that disk.  The tape is the alternate IPL device: a type D IPL in manual mode, and the
stand-alone utility the tape starts runs from the control panel.  The install procedure itself
is IBM's: follow the usual procedure for a licensed internal code install.  What solstice adds
is the machine and its controls: `solstice panel a02 cpfunction N` selects a control panel
function and presses Enter.  The A02's load-source disk is blank, and the utility asks for one
function, 24 (install the licensed internal code); the QA pack presses it at `A600 6001`:

```sh
solstice init a02 --model A02                             # a blank load-source disk
solstice boot a02 --ipl D --keyswitch M --tape os400_v3r2master.tap --no-panel
solstice panel a02 cpfunction 24                          # at A600 6001
```

When the restore ends (`C601 6299` on the panel) the system asks the service processor for the
IPL, and the machine IPLs type A from the disk by itself (`IPL 2` in the events).  The run-time
licensed internal code then initializes from the disk; the service processor's battery clock
it reads is `[clock] tod_start`, by default the host's clock at boot.  It looks for the console
next: `init --model A02` declares one (below); on a machine made with `--remove-station 0.0`,
which declares none, the panel shows **`A600 5001`** -- no console -- and the machine waits
there.

**The console** (`[station."0.0"]`, [configuration.md](configuration.md#the-cisc-machine-a-9402-a02)):
the MFIOP card answers at a second bus unit, its twinax workstation function, as a 9401-P03
arranges it (one card, the console at port 0 station 0).  The licensed internal code IPLs it
with the other bus units, opens it and activates it, and DST talks SNA to the display through
it -- ACTLU, BIND, then its 5250 writes -- with the same twinax controller model the RISC
machine's console uses answering.  The console's TN5250 listener opens on the station's port,
as on the RISC machine.  `init --model A02` declares a 3179-2 on port 2323; the run below names
a 3477-FC in its place:

```sh
solstice init a02 --model A02 --station 0.0=3477-FC:2323
solstice boot a02 --ipl D --keyswitch M --tape os400_v3r2master.tap --no-panel
#   the licensed internal code install, as above, then the IPL from the disk; the console
#   shows the AS/400 logo with the language-feature prompt
tn5250 localhost:2323                     # any 5250 client announcing IBM-3477-FC
```

From the console, follow the usual procedure for an OS/400 install.

The restored machine IPLs from its disk again without the tape, at the keylock's manual
position, to the console's IPL or Install the System display:

```sh
solstice boot a02 --ipl A --keyswitch M --no-panel
```

The operating system installs from the master tape still in the tape unit (`--tape
os400_v3r2master.tap`), by the usual procedure for an OS/400 install.

The workstation function answers the bus transport's initialization with the remote-storage
protocol (flag 08) added to what the licensed internal code offers: the route the display's
answers take.  It is deduced: no measurement of a real 2661 shows it.

`boot --ipl A` (or `B`) IPLs a restored disk directly, as the machine does after the restore.

## The console client

Every twinax display the machine declares listens on its own port, on each `[listen]` address:
`127.0.0.1` unless the declaration names others, so clients on this host only
([The listen addresses](configuration.md#the-listen-addresses)).  A client of a station sees
and keys that station alone ([The twinax stations](configuration.md#the-twinax-stations)).  A
TN5250 client attaches when it announces the station's terminal type -- `IBM-3179-2` for the
console `init` declares, `IBM-3477-FC` for a 3477-FC -- and is refused, with a panel saying which type to reconnect with, otherwise.  More
than one may attach at once: each receives every panel, and input is taken from any.  A client
sees "System not available" after a turning spinner, on the bottom row from the left edge,
whenever no session is bound on the display -- before the system's first BIND, and while the
station is varied off, deactivated or down; otherwise one that attaches is sent the display's
current screen.  console.md describes the display, the terminal type and the keys.  A
System/38's console port also takes a client of the console's own protocol, which announces
`S38-CONSOLE` ([The console's own protocol](s38.md#the-consoles-own-protocol)); `solstice s38tn DIR`
is such a client ([The console client](s38.md#the-console-client-solstice-s38tn)).

## Printing

A machine `init` makes declares a printer station at 3.0 unless `--remove-printer 3.0` takes it
out (configuration.md, [Printers](configuration.md#printers)); its jobs go into
`DIR/printers/3.0/`.  The system configures a printer device for it at the
next IPL, and prints to it once a writer is started on it.  Every spooled file the writer prints
becomes one text file in the station's output folder, a page at a time as it prints; the
`PRINTER` events in the operator log say which.  The front panel shows the printer at work: the
PRINTER bar (the print data taken per second, its lamp blinking with each write) with the jobs
begun and pages printed on in the run beside it (JOBS, PAGES), and under MACHINE a row per
printer -- its address, device and output folder, its lamp lit while a writer holds it.

## A network for the system

A machine that declares the 2723 LAN card (`[lan]`, or on Linux `init --ethernet TAP`) gives the system a
LAN line. On Linux and FreeBSD, `[lan] tap` connects the port to a host TAP interface (configuration.md,
[The LAN port](configuration.md#the-lan-port)).  The host then reaches the system over that
interface as it would reach any host on the segment.  Measured on V4R5 and V4R4.

**Linux: the host's side.**  Either make the interface once and let the machine attach to it, which
needs no privilege at run time:

```sh
sudo ip tuntap add dev sol0 mode tap user $USER
sudo ip link set sol0 up
sudo ip addr add 10.99.0.1/24 dev sol0          # the host's address on the segment
```

with `[lan] tap = "sol0"`; or let the machine make it for each run (`create = true`,
`host_address = "10.99.0.1/24"`), which needs CAP_NET_ADMIN.  To give the run that one
capability and nothing else, as your own user:

```sh
sudo capsh --caps="cap_net_admin+eip cap_setpcap,cap_setuid,cap_setgid+ep" \
    --keep=1 --user=$USER --addamb=cap_net_admin \
    -- -c "solstice boot mymachine --ipl A --keyswitch N"
```

**FreeBSD: the host's side.**  The wire is a tap(4) interface.  tap(4) takes the interface down
and drops its addresses each time its device closes -- each time the machine stops -- so the
host's address goes on a bridge the tap interface is a member of, and the driver brings the tap
up again when the machine opens it.  Make them once, as root, and the machine attaches as your
user:

```sh
sysctl net.link.tap.user_open=1 net.link.tap.up_on_open=1
ifconfig tap0 create
ifconfig bridge0 create inet 10.99.0.1/24 addm tap0 up      # the host's address on the segment
chown $USER /dev/tap0
```

with `[lan] tap = "tap0"`.  To keep it across reboots, put both sysctls in `/etc/sysctl.conf`,
`cloned_interfaces="tap0 bridge0"` and `ifconfig_bridge0="inet 10.99.0.1/24 addm tap0 up"` in
`/etc/rc.conf`, and give the device to the user with a devfs.rules(5) rule.  An address put on
the tap interface itself is gone after the first run, and the next run's line fails at its
bring-up with the link down, the cause and the fix in the operator log.  A machine run as root
can make its own (`create = true`, `host_address`, a name `tapN`), removed when it stops.  A
refusal names its cause and the fix as on Linux: the sysctl at 0, the device not the user's, the
device open in another process (`fstat /dev/tap0` names it), a TUN interface, or an interface
that is no tap (a bridge: make a tap and `ifconfig bridge0 addm tap1`).

Measured under FreeBSD 15.2 (arm64): a V5R4 system with TCP/IP configured on its 2723's line
answers the host's ping, Telnet and FTP (passive and active, a 4 MB file both ways), and taking
the tap interface down and up is told as the link going down and coming back; on V4R5 the line
varies on and off over the wire, run after run (`qa/packs/v4r5-lan-wire.pack`).

At attach the trace names the port's wire, and says when the interface is down, so a
system whose frames go nowhere is seen before its line varies on; it names the adapter's
address and where it came from too (`-- BUS: the LAN port's wire: tap sol0 (attached; the
interface is DOWN), MAC 02:04:ac:1e:81:92 (from the system unique ID 0004ac1e8192)`).  A made
interface is removed when the machine stops, and the trace says so
(`-- BUS: tap sol0: removed`).  An interface that cannot be attached or made ends the boot
before the IPL, naming what to do.

**When the TAP interface cannot be made.**  The run stops at power-on with one line,
`SystemExit: -- BUS: the LAN port did not attach: tap <name>: <cause> -- <fix>; or run the
machine with no network: ...  The machine is not booted without a controller it declares.`,
and nothing is left behind -- an interface the machine made and could not finish is removed
again.  Every cause ends with the way to run without a network: declare `[lan] tap = ""`, and
the port varies on with no wire. A Linux TAP declaration needs Linux; macOS uses vmnet instead.

| Cause | The line says | Fix |
|---|---|---|
| Not Linux or FreeBSD (macOS, Windows, another BSD) | this host cannot attach a Linux TAP interface | on macOS, choose a vmnet mode in `[lan]`; otherwise use Linux, FreeBSD or `tap = ""` |
| `create = true` without CAP_NET_ADMIN | cannot make it: making an interface needs CAP_NET_ADMIN | make it once (`sudo ip tuntap add dev sol0 mode tap user $USER`) and set `create = false`, or run under the `capsh` line above |
| No such interface (`create = false`) | no such interface -- make it once | `sudo ip tuntap add dev sol0 mode tap user $USER; sudo ip link set sol0 up` |
| Another user's TAP interface | it belongs to root (uid 0), not to you | `sudo ip tuntap del dev sol0 mode tap`, then add it again with `user $USER` |
| A TUN interface of that name | a TUN interface -- it carries IP packets | `sudo ip link delete sol0`, then add it again with `mode tap` |
| A bridge, or an Ethernet or other interface | a bridge, not a TAP interface | make a TAP interface of the machine's own and add it to the bridge (`sudo ip link set sol1 master br0`) |
| In use by another process | in use: pid 4242 (openvpn) has it open | stop that process, or give this machine its own interface |
| `create = true`, the name exists | an interface of that name exists already | `create = false` to attach to it, or another name |
| `/dev/net/tun` missing | /dev/net/tun does not exist: ... no TUN/TAP driver loaded | `sudo modprobe tun`; in a container, `--device /dev/net/tun --cap-add NET_ADMIN` |
| `/dev/net/tun` there, no driver | no driver answers it: the tun module is not loaded | `sudo modprobe tun` |
| `/dev/net/tun` not open to you | not open to this user (it is normally mode 0666) | `sudo chmod 0666 /dev/net/tun` |
| The device refuses the TUN/TAP request | does not take the TUN/TAP request | check it is the character device 10, 200; `sudo modprobe tun` |
| `host_address` refused | made, but cannot give it the address ... another interface holds it | another `[lan] host_address` |
| Bringing it up refused | made, but cannot bring it up | `sudo ip link set sol0 up` by hand says why |

**macOS: shared NAT is the default.** A new machine has a 2723-001 LAN adapter in
`shared` mode. In `chassis.toml`, set `[lan] mode` to `host-only`, `bridged` or `none`
when you want another mode, remove fields belonging to the old mode, and supply that mode's addresses as shown in
[The LAN port](configuration.md#the-lan-port). A Linux `tap` name is not a macOS vmnet setting.
For shared NAT, choose a static `guest_address` above `dhcp_end` in the declared subnet;
configure that IP, the subnet mask, `host_address` as gateway and the chosen DNS server in
OS/400. A new machine's `guest_address` is a persistent SUID-derived suggestion, not an IP
automatically configured inside OS/400. If another active Solstice machine declares the same
shared-NAT IP, boot warns, names that machine and leaves this LAN unwired; edit both
`chassis.toml` and the OS/400 interface to use the suggested alternative. This check cannot
see non-Solstice guests or a guest using an address different from its declaration.

For host-only, configure the guest IP and mask in OS/400; the isolated network has no
DHCP and needs no gateway for host-to-guest traffic. For bridged mode, configure the guest IP,
mask, gateway and DNS used by the physical network. The boot prints the settings to enter.

If macOS denies vmnet access, Solstice warns that `sudo` or an Apple-approved
`com.apple.vm.networking` entitlement is needed and runs with the guest port unwired. Other
failures stop the boot. Solstice never changes the chosen mode to another one.

### V4R4 shared-NAT validation

The V4R4 `I_BASE_01`, `B2924_01`, `B2924_02` and `B2924_03` discs were used to install
the system and 5769TC1. After the operator configured the 2723-001 line and TCP/IP by
IBM's documented procedure, the guest reached both `8.8.8.8` and `google.com` through
shared NAT. The guest used its declared static IP, the configured subnet mask, the vmnet
host address as its default gateway, and the declared DNS server; it did not use DHCP.

The Mac host also reached the guest directly at its declared address by ping and
authenticated FTP, including a passive data connection. A V4R4 FTP client needs `PASV`
rather than `EPSV`. Shared NAT adds guest outbound access to host-to-guest connectivity;
it does not expose the guest to unrelated hosts on the physical network without separate
routing or forwarding.

On Linux, while the machine runs, the operator log and `events.jsonl` say as it happens when the link
goes down or comes back, and when the interface is deleted under the port (`LAN  The wire's reader ended: the
interface was deleted`): no frame arrives from it again this run, and a restart attaches one
made again.

**The system's side.**  With automatic configuration on, the system lists the LAN adapter and
its Ethernet port.  Describe a line on the port, give it an address on the host's segment and
configure TCP/IP following IBM's documented procedure; the host then reaches that address over
the TAP interface (ping, FTP, TN5250), and the system reaches the host.

A line carries more than one interface: each interface the system starts on it is answered for.
The system reaches hosts beyond the segment through a gateway on it (the host forwarding between
the TAP interface and its other networks), and those hosts reach the system the same way: ping,
FTP and TN5250 work in both directions.  The port learns the gateway's address by ARP and learns
it again when it changes.  The system does not route between this line and others through the
port: the forwarding setting is taken, but a datagram for another host is not passed up to be
forwarded, and proxy ARP is not answered.

The line description's duplex and line speed are reported to the system as configured, and
beside them the link the port has: full duplex at 10 Mbps, whatever the line names.  The port is
not held to that rate: FTP between the host and the system moves about 1 to 3 MB/s.

**The trace.**  The port writes a line into `trace.log` for every frame it sends or receives,
every ARP and every command from the system, and `[log] lan_trace` (or `boot --lan-trace`) sets
how many of them are kept: `quiet` (the default) the first 8 of each kind, `silent` none,
`verbose` every one.  A kind is the line's shape, whatever its sizes and addresses, so one file
transfer is a handful of kinds.  What is held back is counted by kind at the end of the run, and
a line that names a failure is always written.  Every other trace line is written whatever the
setting.  The run's end reports the port's counters in a `-- LAN port` block: the commands it
took, the frames in and out, the frames dropped, ignored (another station's), discarded (no SAP
open) and lost to a full queue, the frames received that nothing took while a line was up (the
port statistics' discards), the datagrams dropped for a hop that never answered ARP, the frames
the wire announced as they arrived and the idle naps a frame or operator input cut short -- and,
if it happened, that the TAP interface's reader ended.

**When the link goes down.**  Taking the TAP interface down (`ip link set sol0 down`), deleting
it, or taking down the bridge it is a port of is a pulled cable to the port.  The adapter finds
it by its sends: the fifth frame in a row it cannot send fails it, and the system fails the line
at once -- the system operator's message queue gets `CPI5936`, the system tries to restart the
line twice, and then asks the operator with the inquiry `CPA58EE`, while the line, its
controller and device show recovery pending.  A line with no traffic does not notice until it
next sends.  The link coming back does nothing by itself: bring the interface up and recover the
line following IBM's documented procedure; on the restart the port reports the adapter
operational again, the line is active and TCP/IP runs on without being started again.  A line
varied on while the link is down fails the same way, after its start and the two attempts.
The run's `-- LAN port` block counts the link's changes, the adapter's failures and the frames
lost.  The operator log and `events.jsonl` tell them as they happen, as `LAN` events (the link
down and up, the adapter failed, the line operational again) -- at most six a minute, so a
flapping link does not flood them: those held back are counted, in the next event shown and at
the end of the run.  The front panel shows the link on its `LAN` row.

**The communications trace.**  The system's own communications trace of the line works on the
port.  It records every frame the port sends and every frame it takes for the system -- TCP/IP's,
unit data and the link stations' SNA frames alike -- and the printout shows them byte for byte as
`tcpdump` on the host's side of the TAP interface sees them, with the time each was sent or
received.  The frames TCP/IP carries are Ethernet II.  The trace's direction and its filters (a
remote address, SAPs, an IP protocol or address) keep only the frames they match.

A command the IOP itself refuses (a parameter it does not take, a link-station command on a
station not connected, ...) is answered with the IOP's status, and the system logs it and
recovers; the run goes on.  The port's controller halts the run on a command it does not know
or one that does not hold together, naming it, as every controller does.  SNA over 802.2 link
stations works: an APPC controller on the line contacts its partner when a session needs it,
and display station pass-through to another emulated system on the same bridge signs on to it
([Two systems on one bridge](#two-systems-on-one-bridge); [The LAN port](architecture.md#the-lan-port)).
An SNA host controller and an RJE session over the 2723 reach the XID exchange and end with
"contact not successful" when no host answers; going further needs a host partner on the LAN,
and has not been exercised.  IPX is not supported: starting it fails with the system's own
message (CPFE059), and IPX frames on the wire are dropped and counted in the `-- LAN port`
block.  Ending TCP/IP (the interface ends at once), starting it again, varying the line off and
on again, the network status displays, performance collection and the line's and the port's
displays work.  None of the port's state is in a snapshot, so a snapshot is not taken while
the port holds any: a line varied on, a connection open to its task layers or a layer not yet
deactivated, records or trace data owed to the system, a communications trace running.  Vary the
line off first.  One LAN card, a 2723, is attached.

### Two systems on one bridge

Two machines, each with its LAN port, reach each other through a host bridge that has both
TAP interfaces in it.  Make the bridge once; the host's address on the segment goes on the
bridge, not on a TAP interface:

```sh
sudo ip link add br0 type bridge
sudo ip addr add 10.99.0.1/24 dev br0
sudo ip link set br0 up
```

Then either let each machine make its interface (`create = true` and no `host_address`: the
bridge has the host's address) and add it to the bridge after every power-on, since the
interface lasts only from power-on to stop:

```sh
sudo ip link set sol1 master br0      # machine A: [lan] tap = "sol1", create = true
sudo ip link set sol2 master br0      # machine B: [lan] tap = "sol2", create = true
```

or make both interfaces once, in the bridge, and let the machines attach to them
(`create = false`, the default):

```sh
for t in sol1 sol2; do
    sudo ip tuntap add dev $t mode tap user $USER
    sudo ip link set $t master br0
    sudo ip link set $t up
done
```

Until its interface is in the bridge, what a system sends reaches nothing.

**Each its own adapter address.**  Two ports on one bridge need different MAC addresses.  A
machine with no `[lan] mac` takes its address from its system unique ID, so machines with
different IDs differ already.  Copies of one machine -- a copied machine directory, a restored
DASD image with its service processor's store -- share the ID, and so the address: give one of
them its own (`[lan] mac = "02:00:35:27:23:0b"`), or describe one system's line with a
locally administered address of its own, which the port uses in place of the burned-in one.
Each machine's attach line names its burned-in address.

**Each its own names and addresses.**  Copies of one installed system also share its network
attributes and its TCP/IP interface's address: give each system its own control point and
location name under one network ID, and its own address on the bridge's segment, following IBM's
documented procedure.

**TCP/IP between them.**  With a line and an interface on each system and TCP/IP started on
both, a ping from one answers, FTP carries a save file from one to the other and back byte for
byte, and Telnet reaches the partner's Sign On.  Measured on V4R4 and V4R5, a system of each on
one bridge.

**APPC between them.**  With an APPC controller on each system's line that names its partner
by the partner's adapter address -- its MAC's 12 hexadecimal digits without colons -- and its
control point, configured following IBM's documented procedure, the controller stays varied on
and contacts its partner when a session needs one; display station pass-through from one system
shows the other's sign-on panel at its display.  Measured on V4R4 and V4R5.

### Reaching beyond the host

The host can route for the system: it forwards between the TAP interface (or the bridge) and its
other networks, and masquerades the system's segment behind its own address.  On the host, with
`sol0` the TAP interface (or the bridge it is in):

```sh
sudo sysctl -w net.ipv4.ip_forward=1
sudo iptables -t nat -A POSTROUTING -s 10.99.0.0/24 ! -o sol0 -j MASQUERADE
```

or, with nftables:

```sh
sudo nft add table ip solstice
sudo nft add chain ip solstice post '{ type nat hook postrouting priority 100 ; }'
sudo nft add rule ip solstice post ip saddr 10.99.0.0/24 oifname != "sol0" masquerade
```

A host whose firewall drops forwarded packets (Docker sets the `FORWARD` policy to `DROP`) needs
them let through too (`sudo iptables -I FORWARD -i sol0 -j ACCEPT` and
`sudo iptables -I FORWARD -o sol0 -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT`).
The masquerade is not needed when the hosts beyond have a route to `10.99.0.0/24` through this
host.  On the system, make the host the default route and name a name server it can reach
through the host, following IBM's documented procedure.  Measured on V4R4, with a host beyond the
gateway routing back through it: ping both ways, FTP and TN5250 from that host to the system.
The port learns the gateway's address by ARP, and learns it again when the gateway's
MAC changes and the entry ages out; datagrams for a next hop that never answers ARP are dropped
after three tries and counted.

**On the host's LAN.**  To let other machines on the host's LAN reach the system directly, put
the TAP interface in a bridge with the host's physical interface.  The host's address moves from
the physical interface to the bridge, so do this from a local console, not over a connection
through that interface:

```sh
sudo ip link add br0 type bridge
sudo ip link set eth0 master br0
sudo ip link set sol0 master br0
sudo ip link set br0 up
sudo ip addr flush dev eth0
sudo ip addr add 192.168.1.20/24 dev br0      # the host's address (or run the DHCP client on br0)
sudo ip route add default via 192.168.1.1
```

The system then appears on that LAN as a station of its own, with its own MAC and IP address:
give its interface an address of that LAN and the LAN's router as its default route.  Most
wireless interfaces cannot be bridged this way.

### Adding a LAN port to a machine

`init --ethernet TAP` declares the LAN card when the machine is made; to give an existing machine
one, add a `[lan]` table to its `chassis.toml` (configuration.md,
[The LAN port](configuration.md#the-lan-port)).  The LAN units are in the 16-bit form like every
other unit, so adding them adds two resources and re-keys nothing; the keys are derived, never
declared.  At the next IPL, with automatic configuration on, the system lists the adapter and its
port.

A system installed by an earlier solstice with the LAN card declared had every key in the 32-bit
form (the IOP `0xFFFFFFFF`).  It now finds its IOP, its controllers and its displays under keys
it has not seen before, so copy the machine directory before booting it.

## The front panel

A running machine serves its front panel -- the system reference code, the activity meters and
the chassis's facts -- on its control port, `[listen] control_port` of each `[listen]` address
(the loopback address, 127.0.0.1, unless the declaration says otherwise; port 0, unless declared,
is one the host chooses when the run starts); `control.port` in its session names it, a line per
address (`127.0.0.1:40123`), and `solstice panel DIR` reads it there.  The same port takes the
operator's requests -- the control panel's, the drives', a snapshot, a stop -- and answers each:
the panel, the window and the commands are its clients, and so may any program be
([control.md](control.md)).  The file goes when the run ends.  A run killed outright leaves it behind; `solstice panel` connects
only while a run holds the machine's `.lock`, so it then says no machine is running, whatever
has since taken the port.
`boot` opens the panel's window whenever a display is reachable (`DISPLAY` or `WAYLAND_DISPLAY`
set on Linux and FreeBSD; always on Windows and macOS; never on AIX and IBM i) and closes it when the run ends; what the window says (GTK's warnings among it) goes to
`window.log` in the session, and `--no-panel` opens none.
`pluginpanel` draws the panel in its own terminal ([above](#solstice-boot)).  To watch a machine
that is already running:

```sh
solstice panel mymachine             # the panel in the terminal
solstice panel mymachine --window    # the panel in a window
solstice panel mymachine --raw       # what the control port says, a JSON object a line
```

A System/38's panel is its operator/service panel, drawn in the Operator's Guide's layout: the
Control Supply and check lights, the sixteen condition indicators with the code they show,
Run, I/O and Manual, the rotary switches and the maintenance mode switch.  `solstice panel DIR
switches LR[M]`, `load` and `power off` are its controls ([The operator/service
panel](s38.md#the-operatorservice-panel)).

**The panel's head** names the program the run is -- its version, commit and build time, as
`solstice --version` gives them -- and shows the processor's power where it cannot be missed:
the power lamp, steady while the processor has power and flashing briefly every two seconds in
standby, and the run's state beside it, large (`RUNNING`, `STANDBY`).

**The control panel's selections** are the service processor's: the keylock's position and the
IPL type the next IPL takes.  They start as the boot named them (`--keyswitch`, `--ipl`), the
panel shows them (`PANEL  keylock MANUAL   IPL type B`), and they stay with the service processor
across an IPL the system asks for.  The system reads them from the service processor and may
write the IPL type itself; the operator changes them on a running machine:

```sh
solstice panel mymachine keylock N    # turn the keylock: M or N
solstice panel mymachine ipl-type B   # function 02: the type the next IPL takes
solstice panel mymachine ipl          # function 03: start an IPL
solstice panel mymachine cpfunction 21 # deliver a physical service-function notification
solstice panel mymachine power off    # remove the processor's power (manual; no shutdown)
solstice panel mymachine power on     # a machine standing by (plugin): start an IPL of the panel's type
```

A keylock turned on a running machine is what the system sees at its next read of the panel;
the system is not told at the moment it turns.  `ipl` is the control panel's start-IPL function:
with the keylock in manual, the processor is stopped where it stands -- the system is not shut
down first, so use the system's own power-down when it is up -- and an IPL of the type the panel
holds starts in the same run.  `ipl B` selects the type first and `--keyswitch` turns the keylock
first; in any position but manual the function is not enabled, and the command says so and exits
with status 1.  Each command prints what the machine said of its request.

`cpfunction N` sends a single physical service-function notification, with a decimal number
from 0 to 255. Functions 02 and 03 are the panel's own and are refused: ask for them with
`ipl-type` and `ipl`. It requires manual keylock, a running physical service processor, and the
experimental `[machine] panel_services = true` declaration before IPL, which is refused unless
`[machine] environment = "hardware"`. A queued notification
does not guarantee the guest has a handler for that function; the guest decides whether to
accept it. No separate selection or Enter command is required.
This sends a service notification, not a host power or IPL action: use `power` and `ipl`
for those operations. The notification interface does not model a complete physical-panel
function-eligibility table.

**In the terminal** the panel shows the system reference code, the activity meters and the
chassis.  Its keys load (`l`) and eject (`e`) a disc, load (`t`) and unload (`u`) a tape
cartridge, and work the control panel as the window's buttons do: `p` the power (on from
standby; off asks first, and is refused at the key in normal), `k` the keyswitch to its other
position, `i` the IPL type to the next (A, B, C, D), `f` Control Panel Function (type a decimal
number from 0 to 255, Enter sends, Escape cancels), `3` function 03 (asks first).  On a
System/38 the keys are its operator/service panel's: `[` `]` and `{` `}` turn the left and the
right rotary switch, `m` the maintenance mode switch, `l` Load, `p` Power On, `d` a magazine or
an I/O slot's diskettes ([The operator/service panel](s38.md#the-operatorservice-panel)).  `s`
stops the run (a clean stop) and `q` quits the panel (the run goes on).  Each key's request goes on the
panel's own connection to the control port, and the machine's answer is the panel's last word.  In the
path a load asks for, Tab completes what is typed, as a shell does: `~` is the home directory and
a relative path is under the directory the panel was started in, as Enter takes them; directories
and the images the drive takes are offered (a disc: `.iso`, `.iso.bz2`, `.iso.gz`; a tape:
`.tap`), hidden names only after a typed `.`; one is completed, several to what they share and
listed above the prompt.  The path opens as the disc (or the cartridge) in the drive, as its row
shows it, empty when the drive is; Ctrl-W drops its last name, keeping the `/` before it, and
Ctrl-U clears it.  It may be started before the machine; `--once` prints one frame as text.

**The window** is the front panel on dark VFD glass:

* function 11, the system reference code, on a row of 7-segment cells -- the lit segments
  bright with a soft bloom, the unlit ones faintly there -- with the instruction count it was
  posted at, the postings counted, who posted it, functions 12-19 beneath when the service
  processor was handed them, and LIVE or ENDED;
* ACTIVITY: a ten-lamp bar for each meter with a full scale -- the processor (instructions a
  second), the interrupts, the DASD, the optical drive and the tape unit (bytes a second, each
  drawn as an icon that brightens with its operations), the LAN port's frames in and out, the
  bus's op-ends -- with the lamp that blinks per operation, the peak-hold lamp, the rate and the
  full scale; under them a cell for each count without a scale (idle ticks, external and
  decrementer interrupts, faults, IPCF connections, the console's bytes, panels and keystrokes,
  and whether a read is waiting for the operator);
* MACHINE: a row with its lamp for each chassis fact -- the machine's directory, the run's state, step and
  time, the console's station, TN5250 address and clients, each DASD unit with its image and
  lock, the disc and its volume, the cartridge and its volume, the LAN port's TAP interface,
  address and link, the service processor's serial and model -- and the window's last word: a
  request made, or refused.

On a System/38 the window shows its operator/service panel instead of the glass: the lights, the
rotary switches and the button cluster as a 5381 has them, worked with the mouse, beside the
console's own screen, with a menu bar for the tape unit, the diskette drive and the machine
([s38.md](s38.md#the-window)).

**The control panel in a window of its own.**  `solstice-as400-panel DIR` is a separate program:
the system unit's control panel, drawn as the unit's own and worked with the mouse.  Which unit's
panel it draws is the chassis file's.  A machine declared

```toml
[machine]
model = "150"
```

or one presenting a 150's system unit under another model

```toml
[machine]
model = "820"
hardware_model = "150"
```

has the 9401-150's panel: the Function/Data display of eight characters, the increment,
decrement and Enter buttons, the System Attention, Processor Active and Power On lamps and the
power button.  Any other AS/400 has the 9404 B10's.  The 150 has no keylock: function 02 shows
the IPL type and the mode together (`02   B M`), each press of the increment or decrement is the
next of the eight pairs (`A N`, `B N`, `C N`, `D N`, `A M`, `B M`, `C M`, `D M`, and round, the
decrement backwards), and Enter takes the pair.  The mode, Manual or Normal, is the machine's
keylock.

The window is a client of the machine's control port ([control.md](control.md)) -- it shows none
of the window above and needs none of it; the things it reads beside the port are the serial
number in the machine directory, for its nameplate, and the chassis file's model -- so it runs
beside `solstice boot` or `solstice plugin` (with `--no-panel`, or with their own panel as well),
can be started and closed at any time, and attaches again when the machine runs next.  A
System/38 has another panel: there it stays dark.  `solstice-as400-panel DIR --png FILE` writes
one frame.  The desktop calls the window by its unit (*9404-B10 Control Panel*, *9401-150 Control
Panel*) and gives it an icon, the system unit face on (each model's window its own application
id): the program keeps a desktop entry and the icon's files in the user's data directory, as the
System/38's console window does ([s38.md](s38.md#the-window)).  What the machine answers, and
what the panel will not ask, is said in the status line under the panel; the window is the unit
itself, edge to edge.  Its menu bar has what a system unit has beside its panel: **Tape** (the
cartridge loaded; Load tape, New scratch tape, Unload) and **Optical** (the disc loaded; Load
disc, Eject), each on a machine that has the drive and asked as `solstice media` asks; and
**Machine** (the machine and its console's address, Show / Hide status line, and Quit, which
closes the window and leaves the machine running).

* the Power switch and the Power On lamp: a momentary rocker, its upper half Power On and its
  lower Delayed Off; a half goes in only while it is held.  In standby Power On powers the processor on; with the power on Delayed Off
  removes it, asked twice (the first click says what it does, a second within five seconds
  does it) and only with the keylock in Manual.  Processor Active is lit while
  the processor has power; System Attention stays dark (the machine says nothing of it);
* the Function and Data displays: function 11 and the system reference code as the machine
  posts it, dark without power;
* the Select rocker and Enter: the rocker steps the function, 01 to 99 and round, and Enter
  carries it out.  01 shows the IPL type and the mode (`A   M`); 02 selects the IPL type -- the
  rocker then steps it, A to D, and Enter ends the selection; 03 starts an IPL, asked twice;
  04 is the lamp test, every lamp and every dot of the displays lit until the next press;
  12 to 19 show the reference code's other words; any other is sent to the machine as
  `solstice panel DIR cpfunction N` sends it (the CISC machine's install asks for 24 at
  A6xx 6001), its number staying in the Function display.  A new posting takes the displays
  back to function 11;
* the keylock: a lock with its key slot among the four positions.  A click on Manual or Normal
  turns it there, a click on the slot turns it on to the next; Auto and Secure are refused,
  the machine offering neither.  The slot lies towards the position the keylock stands in, an
  arrowhead at that end;
* the Unit Emergency switch: thrown to Off it removes the processor's power whatever the
  keylock's position, as the switch on the system unit does (the control port's `power` request
  with state `emergency-off`); it is asked twice, as Delayed Off is, and the Power switch does
  nothing until it is thrown back to On.

Under the glass, OPTICAL `LOAD DISC...` (a file chooser) and `EJECT`, and on a machine with a
tape unit, TAPE `LOAD TAPE...`, `SCRATCH...` (a new, empty cartridge) and `UNLOAD`: each is the
request `solstice media` makes, live while a run is attached.  PANEL `KEYLOCK` and `IPL TYPE` move the
selection one on at each click (manual, normal; A, B, D), and `IPL (FN 03)` is the
start-IPL function: the first click says what it does, a second within five seconds starts the
IPL.  FUNCTION `▼` and `▲` select a control panel function 01-99, shown on the glass, and
`ENTER` presses it (`solstice panel DIR cpfunction N`): the CISC machine's install asks for 24
at A6xx 6001.  The window's title is
`<machine> - 5250 console <address>:<port>`; Escape closes it and the machine runs on.  Opened
before the machine, it tries every second; when the run ends the last code stays up, ENDED, the
meters falling to zero, until it is closed.  `--png FILE` writes one frame of the window to a
PNG file, with no display.

The window is the host's GTK 4 (4.10 or later) and cairo, found when it is asked for: the
program needs neither to build or to run otherwise, and says so when they are missing.
Install GTK 4 with `pkg install gtk4` on FreeBSD, `apt install libgtk-4-1` on Debian and Ubuntu,
or `brew install gtk4` on macOS.  On Windows install MSYS2's `mingw-w64-x86_64-gtk4` and put
its `bin` on the search path.  `--png` needs only cairo.  console.md
describes what the panel shows.

**On macOS** the libraries are Homebrew's.  The loader does not search Homebrew's directory for
a library asked for by name, so the program looks there itself (`/opt/homebrew/lib` on Apple
silicon, `/usr/local/lib` on Intel) when the loader has not found one: nothing is set in the
environment.  A window's menus are in the menu bar at the top of the screen, as a Mac's are,
not in the window.  The System/38 console's window gives the Dock its icon; the name the Dock
shows is the program's, `solstice` (an application's name is its bundle's, and there is none).  The window server is the login session's: a run started in a terminal on
the Mac opens its window, and one started over SSH has no window server to open it on.  A
process with `SSH_CONNECTION`, `SSH_CLIENT` or `SSH_TTY` in its environment is taken to be such
a one: no display is reachable from it, before GTK is loaded.  A run's window is not opened,
and the panel is the terminal's (`--no-panel` asks for none); a window asked for
(`solstice panel DIR --window`) is refused with the line that says no display is reachable and
names `solstice panel DIR` instead.

**The window is not every host's.**  On **AIX and IBM i** the panel is the terminal's alone: no
window toolkit is used there, and `--window` and `--png` are refused with a line that says so
and names `solstice panel DIR` instead.  Nothing looks for GTK, cairo or a display there.  The
terminal panel is the same panel, with the same keys.

## Snapshots and problem packages

**`snapshot`** asks the machine running in a directory to save its whole state between two
instructions: the processor, main store, every controller and unit, the service processor, the
narration's memory.  It is written to `DIR/storage/snapshots/` as a tar archive (`README.txt`,
`manifest.json`, `machine.state`, the declaration under `config/`), and the machine goes on, or
with `--stop` stops cleanly.  The machine waits while the state is written (under the host clock
the guest sees the wait as time passing); with the clock on instructions a snapshot changes
nothing the run does.  `boot --snapshot-at N` takes one at the first crossing at or past
instruction N, then stops.  The DASD images are not in it.  A qcow2 image keeps the disk as the
state saw it in its own snapshot table, under the package's name (`snapshot-<time>-<step>`,
which `info` lists), and the manifest names that snapshot; the image goes on being written.  A
raw image is named with its size, inode, modification time and generation (`dasdN.img.gen`,
which the first write after every open and every snapshot bumps).  A snapshot's disks are kept
all or none: when one unit's disk cannot be kept, or the package cannot be written, the disks
the other images kept for it are dropped again and the snapshot is refused.  The `SNAPSHOT` event
says how many MiB the images' snapshot tables pin beyond the disks as they stand.  After each
snapshot, `[snapshots] keep = N` removes the oldest packages beyond N (0, the default, keeps every
one), with the disks copied beside them and the disks the images' tables keep for them: oldest by
the instant each was taken -- its manifest's local `taken` less its `taken_offset` (seconds east
of UTC), so a change of the clocks does not reorder them; a package whose manifest records no
offset by the local time in its name, in the host's zone -- then by step, never by the file's
time, and never the package just written.
Only packages named `snapshot-<time>-<step>` in `storage/snapshots/` whose `manifest.json` is a
snapshot's count: a problem package or a checkpoint of such a name is neither counted nor
removed, and the event says so.  Under the
debugger's overlays the images' tables are not written, so `keep` removes no package then and
the event says why.  Nothing
else is ever dropped from a snapshot table: an entry with no package in `storage/snapshots/` -- a
package moved elsewhere or removed by hand, a `-before-resume` disk, an entry another tool made --
stays, and the `SNAPSHOT` event and `info` warn of it, with how many MiB only such entries pin, and
name the command that drops one (a package kept elsewhere may still need it: whether it does is
the user's to say).  **`snapshot DIR --delete NAME`**, with the machine stopped, removes what
NAME names.  A NAME with a `/` is a package's path: that snapshot package -- a file named
`snapshot-*.tar` or `snapshot-*.tar.gz` whose `manifest.json` is a snapshot's; any other file is
refused -- goes, with the disks copied beside it when its manifest names them there (a `.dasd`
directory it does not name is left, and said) and the disks the DASD images' tables keep for it
-- unless a package of its name stays in `storage/snapshots/`, whose disks they are.  A link
given as the package is followed: the package it leads to goes so, then the link.  Any other NAME is a package in `storage/snapshots/`,
by its name (`snapshot-<time>-<step>`) or file name, removed so (a file of that name whose
manifest is not a snapshot's refuses the deletion); or, when there is none, the
entries of that name the tables keep (a `-before-resume` disk, the disks of a package kept
elsewhere), dropped.  A NAME that is none of these is refused.  Everything is checked before
anything is removed, and a refusal removes nothing: a running machine, a DASD image that cannot
be opened or is held, an image whose table the deletion changes that cannot be opened to write
(left mid-update: the images it only reads are opened read-only, so such an image refuses no
deletion that leaves it alone), and a resume `init --from` prepared that still stands on an image
the deletion would change -- in the machine (`storage/resume.json`), or in another machine made
from one of its packages taken under the debugger's overlays, which stands on its images as they
are.  What releases it is removing that machine's `storage/resume.json` and
`storage/resume.state`, or a `boot --resume` of that machine, whose run writes the image -- but
not under the debugger's checkpoint overlays with `disk_writes = "discard"` or `"new"`, whose
writes from the first checkpoint save on never reach the image (`"keep"` folds them into it when
the run ends); the refusal says which for that machine's declaration.  Another machine is found by the notes beside the overlays in this
machine's checkpoint directory (`<overlay>.machines`), which `init --from` writes; one no note
names -- made from a package whose chains had no layer yet, or whose overlays lie in another
directory -- is not found, and its resume is refused after the deletion.  Under a debugger's checkpoints the images are only read
and each disk is its image under a copy-on-write overlay ([Checkpoints](debugger.md#checkpoints)):
a snapshot taken then (package format 3; a build that reads layer files, formats 1 and 2, refuses it) also names each
disk's overlay chain -- the overlay's directory and name, its layers, the image's generation when
the overlay was attached -- the writes so far frozen into a layer that is kept as long as the
run's checkpoints are.

**`init DIR --from PACKAGE`** makes a machine directory from a snapshot (or a problem package
that holds `machine.state`): its declaration, with each disk unit's image named where the
snapshot found it, and in its `storage/` the service processor's store and the state.  A disk
the snapshot kept in its qcow2 image's snapshot table is written as the new machine's own image,
the unit's own name (`DIR/storage/dasd<N-1>.qcow2` for disk unit N, its stored clusters copied),
and the image it came from is not changed, so a snapshot makes a machine as often as it is asked
while the image keeps it; a disk the package carries is copied to the unit's name the same way.
When `DIR` is the machine the image is in (the image is at `DIR`'s own path for it, by its
directory's canonical path -- a link at that path to an image elsewhere is replaced by a new image,
never written through), the snapshot is applied to the image instead; the disk
as it stood is kept first as a snapshot of its own (`<name>-before-resume`) when it was written
since -- not when it is the disk an earlier `init --from` applied there, unchanged since, which
that snapshot keeps.  Each file `init --from` writes is written whole or not at all (a temporary
file, synced, renamed into place), the disks it copies are synced, and the resume's manifest
(`storage/resume.json`) is written last: an earlier one is removed before anything else is
written.  An `init --from` stopped part way -- a host crash, a full disk -- leaves a directory
`boot --resume` refuses, never an earlier resume's manifest beside this one's disks; run it again
(`--force`).  The service processor's store is written the same way at every save.
The resume's manifest records, for each image `init --from` wrote, the image the state
names for its disk (`made_from`), and a unit resumes on a made image only when the state names
that image for it: the units' `image` lines swapped after `init --from` are refused, naming both.
A snapshot's manifest names that image as a disk reference's `state_image` when it is not the
reference's `image`: the copy a package carries beside it is named, while its state names the
machine's own image; a machine resumed on an image `init --from` wrote saves a state that still
names the first machine's image.  `init --from` takes `made_from` from it, in place too.  A
package with no `state_image` (an earlier build's, which copied each disk under its image's own
file name) is resumed as that build resumed it: each carried copy made under its file name, and
the unit takes the state that names an image of that file name.
`init --from` refuses, before it writes anything, a package whose snapshot is no longer in
the image's table, a new image that would be another unit's image or the image a unit's disk is
read from (or whose generation file, or the new image itself, would be that image's generation
file) -- its own unit's too, by the file's identity: the machine's directory under another
name (a bind mount, a hard link, a name differing in case only) is not that machine -- and an
image the snapshot is applied to in place that cannot be opened to write (held by a run, left
mid-update, unreadable), or an image a disk is read from that a run holds (the refusal names
its pid): each image a disk is made from is read under its lock, so no run takes it, and
nothing drops the snapshot from its table, until the disk is made.  **`boot DIR
--resume`** builds that machine as the snapshot's own boot did -- the IPL type, keylock and
media are the snapshot's, never the command line's -- reads the state over it and runs on from
the instruction it stood at.  A resume refuses, naming the image, a raw DASD image that has been
written since the snapshot: a snapshot is resumed once, against the images as they were.  Read
back, the machine must save as exactly the state it read, or the resume is refused, naming the
sections that differ.  A package that names overlay chains -- a debugger checkpoint, or a
snapshot taken under the overlays -- resumes each disk over its chain again, by the debugger:
the directory's `[debug]` table needs an endpoint and `checkpoints`, or the resume is refused, as
it is when a chain's image has been written since its overlay was attached (the run's disk
writes folded into it with `disk_writes = "keep"` or `"new"`, or a boot without the overlays) or
a layer is gone.  A checkpoint also puts back the control panel's selections, a power request
and what the front panel had seen of the service processor's panel; an archival snapshot takes
the boot's keylock and IPL type (the manifest's) and the front panel's view begins blank.  A
snapshot whose bus section is version 1 (taken by a build before the
inbound records said which are refused ones sent again, and before the answers held for
maintenance messages were kept) is read at version 1 and saved again at
version 1 for that comparison; records it holds as sent again are read as never posted, so a
refusal that comes back late on their connection, before they have gone, can be queued ahead of
them.  With the clock on instructions (`[clock] source = "instructions"`) and
no operator input, a resumed run is the uninterrupted run instruction for instruction.  The
run's counters go on from the state's, so the end-of-run CALLOUTS block counts the machine's
whole life; a resumed run adds a line with its own callouts since the resume.  A TN5250 client
of a station whose session was bound at the snapshot is shown its screen at once, not the
"System not available" prompt ([System not available](console.md#system-not-available)).
The snapshot's declaration carries its `[debug]` table, so a resumed run serves the debugger
the snapshotted machine declared (edit the table in the directory `init --from` made to change
it): its endpoints open before the run.  `boot --resume` is not held -- a client that attaches
with a pause pauses it within 4096 instructions; `plugin --resume` stands by first, and a client
that attaches with a pause there holds the resumed machine at its first instruction
([A resumed machine](debugger.md#a-resumed-machine)).
A snapshot of a run a debugger wrote to stays DEBUG-TAINTED when resumed.

```sh
solstice snapshot mymachine --stop
solstice init resumed --from mymachine/storage/snapshots/snapshot-2026-10-03T14-02-11-700001444.tar
solstice boot resumed --resume
```

**`panic`** is for a machine in trouble: the running machine stops and writes a problem package
to `panic/` in its session (`DIR/sessions/current/panic/`) -- its whole state (`machine.state`,
main store included), a report (the processor, the bus, the service processor, the stop dump),
every display's screen as text with the nondisplay fields blanked, the run's logs and the
declaration -- compressed with the host's
`gzip` when there is one.  Its first member, `README.txt`, is a warning, printed as well: **the
package can contain secrets** (whatever was in main storage, passwords typed since the IPL
among it), and it names what this package holds.  The home directory and the user's name are
replaced in its text.  A machine that does not take the request within five seconds, or a
directory where no machine runs, gets a package of what its last session holds (the logs, the
declaration, the last stop's state when `[log] keep_state_at_stop` kept one), written into that
session's `panic/`, and the command says so; a machine with no session yet has nothing to
package.
