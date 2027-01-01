# The machine declaration

`chassis.toml` declares the machine: the hardware the IOP reports, each part once, and what each
device is attached to on the host.  `init` writes it into the machine's directory, and every
boot of that directory reads it and never rewrites it.

```sh
solstice config                            # the schema, as text
solstice config --md                       # the schema, as the table below
solstice config --config my.toml           # a file validated and written back as it declares
solstice init mymachine --chassis my.toml  # a machine declared by the file
```

Every fact is said in one place.  A required key is always written; an optional key has one
default and is written only when it differs from it -- except `[listen] addresses`, which is
always written, with two commented alternatives under it, because it decides who can reach the
stations and the control socket.  What is derived is never written: each unit's resource key and unit-address format,
the 16-bit form every key takes, a storage unit's serial when it is the reference
pattern, the LAN adapter's address (from the system unique ID).  The IPL type, the keylock and
the media are the boot's flags or the control panel's, never the file.  The serial number and unique ID are kept in the
service processor's store, never in the file.  `init` writes them there: the values `--serial` and
`--unique-id` give, else values it picks at random
([The machine's identity](running.md#the-machines-identity)).  A key the schema does not know
is refused by name, and a file of another machine format is refused, naming both formats
([The machine format](#the-machine-format)).

The declaration says the hardware, not the release of the system: no release is declared or
recognised, the machine takes what it needs from the copy it places
([Releases](architecture.md#releases)), and one declaration serves every release alike (V5R2's licensed internal code needs more than
128 MB of main store).

## An example

This command

```sh
solstice init mymachine --main-store 256 --serial 10-12345 --unique-id 0004AC001234 \
    --disk-unit 1=6717 --disk-unit 2=6717 --disk-unit 3=6607 --disk-unit 4=6607 --load-source 1 \
    --station 0.0=3179-2:2323 --station 1.0=3179-2:2324 --station 2.0=3477-FC:2325 \
    --printer 3.0 --ethernet sol0
```

writes

```toml
# The machine's declaration, written by `solstice init`.  Every boot of this directory reads it
# and never rewrites it; a boot names the IPL type, the keylock and the media on its command line.

# the machine format: the schema of this file and the layout of its directory, together
format = 2

[machine]
model = "150"                  # the system unit's model ("" = not written)
feature = "2270"               # the processor feature ("" = not written)
main_store = 256               # MB
environment = "hardware"       # the firmware environment: simulator or hardware

[iop]
type = "6756"

[workstation_controller]
type = "266C-001"

[station."0.0"]                # the system console
device = "3179-2"
port = 2323                    # its TN5250 listener

[station."1.0"]
device = "3179-2"
port = 2324

[station."2.0"]
device = "3477-FC"
port = 2325

[printer."3.0"]
device = "3812-1"
output = "printers/3.0"        # one file per job, relative to this file

[listen]
addresses = ["127.0.0.1"]      # every socket: 127.0.0.1 = this host only
# addresses = ["0.0.0.0"]      # every interface: other hosts reach the stations and the control socket
# addresses = ["127.0.0.1", "192.168.1.20"] # this host, and one interface by its own address

[disk_controller]
type = "6717-050"

[disk_unit.1]                  # unit 1 on the disk controller
type = "6717-050"
image = "storage/dasd0.qcow2"  # relative to this file
load_source = true             # the load-source disk unit

[disk_unit.2]
type = "6717-050"
image = "storage/dasd1.qcow2"

[disk_unit.3]
type = "6607-050"
image = "storage/dasd2.qcow2"

[disk_unit.4]
type = "6607-050"
image = "storage/dasd3.qcow2"

[optical_controller]
type = "6320-002"

[optical]
type = "6320-002"

[tape_controller]
type = "63A0-001"

[tape]
type = "6380-001"

[lan]                          # the adapter and its port: one card
type = "2723-001"
tap = "sol0"                   # the host TAP interface its frames go to
```

* **Which disk is the load source**: the `[disk_unit.N]` that says `load_source = true`, exactly
  one, any unit.  It is the disk an A, B or C IPL reads; a D install writes the licensed internal
  code to the disk the system picks -- one that already carries it, else unit 1
  ([More than one disk unit](#more-than-one-disk-unit)).
* **Which unit is which**: each disk unit is its own table, N its unit number on the controller
  (its resource key is `0x01NN0000`), with its type and its DASD image, a path relative to the
  file (`init` names unit N's `storage/dasd<N-1>.qcow2`).  Two units naming one image are refused.
* **Every display names its port**: `[station."P.S"]` has `device` and `port`, both required, and
  every listener binds each `[listen]` address (127.0.0.1 unless declared; the file always
  says it, and uncommenting `0.0.0.0` or an interface's own address opens it).  A printer is
  `[printer."P.S"]` with its `device` and `output` folder (`init` names `printers/P.S`).
* **A type** is `CCIN-model`; a CCIN alone is a blank model (`"6756"`), and `"-001"` a blank CCIN
  (the reference tape unit's).  A device is spelled as its terminal type without the `IBM-`
  prefix: `3477-FC`.
* **`[clock]`** and **`[log]`** appear only when a key differs from its default.  A `[log]` key's
  boot flag (`--log-level`, `--wall-clock`, `--bus-trace`, `--lan-trace`, `--twinax-trace`,
  `--show-hidden-input`) applies to that boot only, and the banner says so.
* **`[debug]`** is the run's debugger: on the PowerPC AS machine its endpoints (`gdb_listen`, `api_listen`), what a client
  may do (`access`: read, checkpoint or write), `allow_remote`, `checkpoints`, `token_file`, and
  what becomes of the disk writes under the checkpoints' overlays (`disk_writes`, `disk_writes_to`).
  It too appears only when a key differs from its default; with no endpoint the run has no
  debugger.  No boot flag sets it ([debugger.md](debugger.md#declaring-a-debugger)).

## The machine format

`format`, the first key of the file, is the machine format: one number for the schema of the
declaration and the layout of the machine directory it sits in ([The machine
directory](running.md#the-machine-directory)), together.  `init` writes it.  A program reads only
its own format: a file of a lower one, or with no `format` key (format 1, every machine made
before the key), is refused at every command that opens the machine, naming both formats and the
remedy, to make the machine again with `init`; a file of a higher one is refused as one a newer
program made.  The format goes up when a machine `init` makes could not be read by the program
before it, or when the directory's layout moves; a key added with a default leaves it as it is.
The program's own version is a separate number.

| format | read by |
|---|---|
| `2` | solstice 0.4.0 and later |

## The firmware environment

`[machine] environment` says which firmware environment the licensed internal code runs under.
`init` declares `hardware`, and the file says so; `init --environment simulator` declares the
key's default, `simulator`, and leaves the key out.  A chassis file that names none is the
simulator's.  `config DIR --environment ...` changes a machine's: a V4R4 system installed under
the simulator environment IPLs to Sign On under the hardware environment.

```toml
[machine]
model = "150"
feature = "2270"
main_store = 256
environment = "hardware"       # the firmware environment: simulator or hardware
```

* **`simulator`** (the key's default): the environment the simulator firmware gave the licensed
  internal code.  The machine answers the requests the code makes of that firmware.
* **`hardware`** (experimental; what `init` declares): a real system unit's.  The service processor is a unit of the bus; the machine
  presents what the system unit's firmware and service processor present, and places the
  vector object of `[machine] hardware_model`, else of `model`, which the image profile must name
  (it names one for `"150"`; another model is refused at the IPL); the processor runs no faster
  than `[clock] rate`; and an IPL the system asks for -- the one that ends the licensed internal
  code install -- is carried out by the service processor within the run.
  [The hardware environment](architecture.md#the-hardware-environment) says what the machine
  supplies under it.  It is experimental: V4R3, V4R4 and V4R5 install and IPL under it, while
  V5R1 and V5R2 are measured under the simulator environment only -- make their machines with
  `init --environment simulator` -- and the simulator environment is the control the hardware
  environment is measured against.  A store the bus has no answer for stops the run under it,
  by design, with the access named.

  The system unit's model and processor feature are two values in its VPD; the system unit
  itself is the hardware the vector object drives.  `hardware_model` separates the two under
  the hardware environment: it names the model whose vector object is placed, whatever `model`
  and `feature` the VPD says, so a declaration can present another model's VPD (`model = "820"`,
  `feature = "2395"`) over the 150's system unit (`hardware_model = "150"`), or an 810's
  (`model = "810"`, `feature = "2466"`).  The 810's feature is a 1-way processor feature: the
  machine has one processor, so a feature of more ways is not one it can present.  The
  processor, its cache description and the I/O VPD the hardware environment presents are the
  machine's own either way, except the cache lines, which are `model`'s processor's: a 64-byte
  instruction block and a 32-byte data line for a 150, 128 and 128 for an 820 or an 810.  A
  model the machine does not know presents its system unit's lines, so any other model over the
  150 presents the 150's 64 and 32.  The data line is the line `dcbz` zeroes.  What the system
  reads from the VPD -- the model the service tools and the hardware resources show, the
  processor feature -- is the declared `model` and `feature`.  Without the key the vector
  object is `model`'s.  The simulator environment places the simulator's vector object
  whatever the model, and refuses the key.

  The machine type is the service processor's: `init` writes `model`'s into the new machine's
  store (`storage/sp-nvram.json`) -- 9406 for an 820 or an 810, 9401 for a 150 and for a model
  it names no type for, the reference machine's -- and the store keeps it from then on.  A
  machine made before keeps the type its store holds, whatever `model` it is declared since;
  `info` shows the store's type.  A presented 810 or 820 (and similarly a CISC 9404-200) that
  passes the install's system password check by bypassing it, as the QA packs do, runs on the
  bypass's grace period from then on, and a machine kept long enough reaches the end of it.

## The CISC machine: a 9402 A02

`[machine] image` says what the image is. `risc-i-base`, the default and never written, is SLIC
placed from the install disc's or the load source's I_BASE objects on the PowerPC AS processor.
`cisc-v3r2-tape` is OS/400 V3R2's licensed internal code, IPLed from its install tape on the
IMPI processor ([The CISC machine](architecture.md#the-cisc-machine); the machine itself is
described in [impi.md](impi.md)). `init --model A02` declares that machine, a 9402 A02; `--model
F02`, `--model F04`, `--model D02`, `--model B10` and `--model 200` declare the others
([The 9404-200](impi.md#the-9404-200), [The 9402 D02 and F04](impi.md#the-9402-d02-and-f04)):

```sh
solstice init a02 --model A02
solstice boot a02 --ipl D --keyswitch M --tape os400_v3r2master.tap --no-panel
```

```toml
[machine]
model = "A02"
feature = "25A0"
main_store = 8
environment = "hardware"
image = "cisc-v3r2-tape"

[iop]
type = ""

[station."0.0"]                # the system console
device = "3179-2"
port = 2323

[disk_unit.1]
type = "6607-030"
image = "storage/dasd0.qcow2"
load_source = true
serial = "0000001"

[tape]
type = "6335-001"
serial = "0000000"
```

The A02's rules:

| key | rule |
|---|---|
| `[machine] model`, `feature` | `A02`, processor feature `25A0` |
| `[machine] main_store` | 8 to 2040 MB, a size main-storage cards present ([Main store](impi.md#main-store)); 32 MB by default |
| `[machine] environment` | `hardware`: the service processor is bus unit 0 |
| `[iop] type` | empty: the MFIOP's own resource entry carries its card type, and the declaration names none |
| `[disk_unit.N]` | one or more disk units on the MFIOP, each its own image, exactly one the load source; no controller section ([Several disk units](#several-disk-units)) |
| `[tape]` | one tape unit on the MFIOP, `6335-001`, `6341-001`, `6343-001` or `6378-001`; no controller section ([The tape unit](#the-tape-unit)) |
| `[station."0.0"]` | the system console (below) |
| `[lan]` | none, or a `2617-001` LAN IOP (below; OS/400 V2's `2625-001`), its wire the host's as the RISC port's ([The LAN port](#the-lan-port)) |
| optical drive | none |

**The disk unit.** The disk unit is a `6607-030` unless `--disk-unit 1=TYPE-MODEL` names
another. The A02 accepts `6602-030`, `6606-030` and `6607-030`, and the V2 units `6103-030` and
`6104-030`. Its image holds the unit's size in sectors of 520 bytes
([The DASD image's file](#the-dasd-images-file)): a `6607-030` is `0x7D0000` sectors, 4,062 MiB.
The `6713-030`, which the V3R2 licensed internal code also names, is withheld in every position:
the install halts on it as the load source, the only position measured, and why is not yet
understood.

**Main store.** The A02 takes 8 to 2040 MB, a size main-storage cards present
([Main store](impi.md#main-store)), and `init` declares 32 MB. The licensed internal code reads the size from the
main-storage vital product data and the primary directory's size, which the hand-over writes for
the size chosen, and sizes its storage management by it. At 8 MB it creates three page-out and
three asynchronous-I/O tasks, and at 16 MB four of each; how many it creates above 16 MB has not
been looked at.

**The load-source disk.** `init --model A02` makes the disk blank, all holes. The install
formats it and restores the licensed internal code from the install tape alone: the
stand-alone utility asks a model whose name begins with A for no model-unique tape.

**The console.** One display at `[station."0.0"]`, port 0 address 0, the primary console's
place, declares the MFIOP card's twinax workstation function. The card then answers at a second
bus unit, as a combined-function IOP of the same family does. Card position 2 holds the
workstation function, type `2661-001`, whose resource table names its controller (`00FFFFFF`)
and the console station (`000000FF`, the display's type). The system IPLs it with the other bus
units and opens it, and its workstation connection reaches the workstation controller. The MFIOP
itself, bus unit 1, reports its own card type, `2642-001`, and keeps the disk and the tape.
Without the station there is no second unit, and the service tools show `A600 5001`.

`init --model A02` declares the station, a 3179-2 on TCP port 2323.
`--station 0.0=TYPE-MODEL:PORT` puts another display of the catalog in its place, and
`--remove-station 0.0` makes a machine with no console. Printers may sit beside the console at any other address
(`--printer P.S=TYPE-MODEL`, `[printer."P.S"]`), each a station of the same function. Declare
them on port 1 and up: a printer on port 0 beside the console keeps the console from activating.
`init` declares none. A second display, or a printer on a machine with no console, is
refused.

```toml
[station."0.0"]                # the system console, on the MFIOP card's workstation function, port 0
device = "3179-2"
port = 2323
```

**The LAN card.** `[lan] type = "2617-001"` declares a 2617 LAN IOP: a card of its own at bus
card position 3, beside the MFIOP. Its resource table names the IOP and its Ethernet port
(`00000000`), both `2617-001`; the system adds the adapter between them itself. OS/400 names the
three `CMB02`, `LIN01` and `LIN011` on an A02. An
Ethernet line description on the port (`CRTLINETH ... RSRCNAME(LIN011)`) varies on to the port.
The port's station address is `[lan] mac`, else the one the system unique ID gives, else the
default, as the RISC port's. The port's wire is the host's, declared and opened as the RISC port's
([The LAN port](#the-lan-port)): a TAP interface, `tap` (Linux, FreeBSD; attached, or made with `create`), a
vmnet mode (`mode = "shared"`, `"host-only"`, `"bridged"`; macOS, under `sudo`; on Windows a mode is
its TAP interface), or none. What the port answers is in [impi.md](impi.md#the-2617-lan-iop).
V2R1 knows no 2617: on a D02 running V2R1, `[lan] type = "2625-001"` declares its Ethernet
IOP, the 2625, at the same position, with the same wire; its resource table adds the adapter
(`00FFFFFF`) between the IOP and the port ([The 2625](impi.md#the-2625-os400-v2s-lan-iop)).
`init --ethernet TAP` declares the 2625 on the D02, the 2617 on the A02, the F02 and the F04.
The 2625 carries TCP/IP on an `*ETHV2` line; SNA over it does not connect yet.

```toml
[lan]                          # the 2617 LAN IOP, bus card position 3
type = "2617-001"
tap = ""                       # no wire; "sol3", a TAP interface
```

**Whose code the card runs.** `[lan] code` says it. `"stand-in"`, the default, is the emulator's
own port in the card's place: it answers the system as a 2617 does and needs nothing more.
`"own"` is the card itself: its 68000 processor, its storage, its bus adapter and its Ethernet
controller, running the card's own ROM, its diagnostics and the programs the system loads into
it at a vary-on. The ROM is yours, from your V3R2 install tape:

```
solstice init DIR --model A02 --ethernet sol3 --lan-code-from os400_v3r2master.tap
```

reads it from the tape into `DIR/storage/lan-2617.rom` and writes `code = "own"`. A machine
declared `"own"` without the ROM does not start and says how to fetch it. The ROM is the 2617's:
a `2625-001` declaration takes `code = "own"` only as a refusal. With its own code the
card runs its diagnostics at every IPL, which the system waits two to three minutes for, and
the system knows the card by other resource addresses than the stand-in's: a disk installed
with one finds a new adapter and port when it IPLs with the other, and a line description
then has to name the new port (`WRKHDWRSC TYPE(*CMN)` shows it).

```toml
[lan]
type = "2617-001"
tap = "sol3"
code = "own"                   # the card's own code; its ROM in storage/lan-2617.rom
```

**The IPLs.** A boot with `--ipl D` is an IPL from the install tape; `--tape` names a SIMH
`.tap` (or an AWSTAPE `.aws`) of it. The stand-alone utility the tape starts runs from the control panel. `solstice
panel DIR cpfunction N` selects function N and presses Enter, and a function the system has not
enabled is refused, as the panel does nothing. `solstice media DIR --tape load TAP`, or `eject`,
changes the cartridge while the machine runs.

When the licensed internal code install completes (`C601 6299`) the system asks the service
processor for an IPL, and the machine IPLs again by itself: type A, from the load-source disk,
with the IPL parameters the system staged. The run's events record it as a `RUN` event, and the
events of the next IPL are numbered `IPL 2`.

`--ipl A` and `--ipl B` IPL the machine from the licensed internal code on its load-source disk
directly. The hand-over reads the disk's IPL directory and places the control address table, the
nucleus and the overlay area as a tape IPL places its own; `--ipl B` takes the directory's B
side. No cartridge is needed. A disk with no licensed internal code on it stops the boot, and the
boot says so. `--ipl C` is refused.

### The F02, F04, D02, B10 and 200

| model | machine type | `feature` | `main_store` | the MFIOP | the disk unit `init` declares | `[tape]` | the workstation function |
|---|---|---|---|---|---|---|---|
| `A02` | `9402` | `25A0` | 8 to 2040, 32 by default | 2642-001 | `6607-030` | `6335-001` (pos `00`) | 2661-001 |
| `F02` | `9402` | `2584` | 8 to 2040, 32 by default | 2642-001 | `6607-030` | `6335-001` (pos `00`) | 2661-001 |
| `F04` | `9402` | `2584` | 8, 12, 16 (8 by default) | 9143-001 | `6104-030` | `6343-001` (pos `00`) | 2661-001 |
| `D02` | `9402` | `2584` | 4, 8, 12, 16 (8 by default) | 9146-001 | `6103-030` | `6341-001` (pos `00`) | 2638-001 |
| `B10` | `9402` | `2508` | 4 to 255, 8 by default (below) | 2507-001 | two `6100-015` | `6341-001` (pos `00`) | 6140-001 |
| `200` | `9404` | `2030` | 8, 16, 24 (16 by default) | 917B-001 | `6606-030` | `6378-001` (pos `07`) | 2661-001 |

The model's machine type, MFIOP and workstation function types follow from `[machine] model`; the
declaration names none of them. The F02's install asks for its model-unique LIC tape, as the A02's
and 200's do not. Model `200` (`init --model 200`) declares a 9404-200 with processor feature
`2030` (hardware main-store sizes `8`, `16` or `24` MB, `16` MB by default), a `917B-001` MFIOP, a
blank `6606-030` load-source disk (`6602-030`, `6606-030` and `6607-030` are valid for multi-disk
layouts), a `6378-001` tape unit at MFIOP bus position `07`, and the default twinax console at
`0.0`. Because position `07` belongs to the `917B-001` tape drive (key `07000000`), declaring
`[disk_unit.7]` on model `200` is refused. `[mfiop]` remains B10-only and is refused on model
`200`.
A B10 comes with two disk units, as its configuration list shows them (`--remove-disk-unit 2`
takes the second out), and its install asks for the B10's model-unique LIC tape; `init` leaves a
stand-in for it in `storage/model-unique-lic.tap`
([its model-unique tape](cisc-b-models.md#the-9404-b10-and-b20)).
`init --model B10 --own-code` declares it with its cards on their own code: `[mfiop] code =
"own"`, the 6140 at card position 2 with the console at `2.0.0` and the 5225-1 printer at
`2.0.1` on its cable (`--printer 2.0.1=5225-1` and `--remove-printer 2.0.1` put a cable printer
in and take it out); see [Installing OS/400 V1R1 on one](impi.md).

A B10 whose 2507 runs its own code (`[mfiop] code = "own"`) also has the 2507's 6152 Comm Adaptor
(EIA-232 / V.24), with one port, in the card's adapter slot 2. The card's program finds it at
start-up and tests it, and OS/400 sees the port. `[mfiop] line_speed` sets the line's speed in
bits a second, from 600 to 19200 (9600 by default). `[mfiop] line` gives the line a far end: the
line is carried between processes as UDP datagrams (a serial pseudowire), the two ends peers.
`"udp ADDRESS:PORT PEER:PORT"` on each of two B10s, each naming the other, joins their ports;
`"udp ADDRESS:PORT"` on one end answers whichever far end sends first (the end behind a NAT names
the other). The `sdlc_peer` example program (`cargo run --release -p solstice-machine-impi
--example sdlc_peer -- ADDRESS:PORT`) is an SDLC station a B10 names as its far end, and Meridian
carries the line onto an Ethernet, over DLSw, or straight to a snusnu concentrator (see
`meridian`'s `[snusnu]` table). Meridian can also run in the B10's own run, to a snusnu
concentrator for example:

```toml
[mfiop]
code = "own"
line = "meridian"             # the 6152's line to Meridian in this run

[[meridian.line]]
machine = "mfiop"
station = "C1"
role = "secondary"
snusnu = "SNUSNU.SVC"         # the route the line's link reaches
cp = "NET.B10"                # the B10's control point, as the network knows it

[meridian.snusnu]
url = "wss://concentrator.example.net/router/v1/ws"
token_file = "snusnu.token"   # relative to chassis.toml, read when Meridian starts (or token = "...")
```

That is one program, no UDP between the card and Meridian, and Meridian's log is the session's
`meridian.log`; `[meridian]` below lists its tables. A datagram lost on the way is a frame lost on the
line, which SDLC recovers from by itself; duplicated or reordered datagrams are dropped, the leads
ride in every datagram, and a far end not heard for five seconds drops its leads. Without
`[mfiop] line` the line has nothing at its far end. On the stand-ins the B10 has no 6152.

Two B10s joined directly whose SDLC lines are both negotiable (`ROLE(*NEG)`) can stop in the
exchange of identifications when both lines come up within a moment of each other: the link
never forms, and both lines and controllers are left recovery pending. This is OS/400 V1R1's own
behaviour, not the pseudowire's. Varying the line off and on again on both B10s (`VRYCFG
CFGTYPE(*LIN) STATUS(*OFF)`, then `STATUS(*ON) RANGE(*NET)`), one a few seconds after the other,
brings the link up. A line on one side set `*PRI` or `*SEC`, or Meridian between the two, avoids
the stall.

The pseudowire's datagrams are a first form and may change in a later release: their records
(frames, and the leads as an EIA-232 / V.24 line has them) are expected to grow for other
interfaces and for more than two stations on a line. Configurations using `[mfiop] line` may then
need changing.

The B10 takes any whole number of MB from 4 to 255, beyond the 16 MB a real B10 had. 255 MB is
the most OS/400 V1R1 runs at. At 256 MB it would IPL and show Sign On, but its storage
management creates no page-out tasks, and the system hangs the first time a job needs a free
page frame ([OS/400 V1](impi.md#os400-v1)), so 256 is refused.

A large main store needs a larger load source. OS/400 Release 1 keeps disk space equal to main
store for its main-storage dump (announcement letter ENUS288-287). The B10's default
`6100-015` holds 315 MB, and at 255 MB the operating system's restore ran out of room even on
a 400 MB `6103-030`. Declare a `6104-030` (`--disk-unit 1=6104-030`); V1R1 installed on one to
the Main Menu at 255 MB.

### Several disk units

The MFIOP holds one disk unit or several. Each is its own table, `[disk_unit.N]`, N its position
on the MFIOP from 1 to 126 (its resource key `NN000000`), with its type and its DASD image, a
path relative to the declaration. On model `200`, position `7` (`07000000`) is reserved for the
`917B-001` MFIOP's internal tape drive, so `[disk_unit.7]` is refused. Two units naming one image
are refused, and exactly one says `load_source = true`: the unit an IPL of type A or B reads,
whose resource entry alone carries the load-source flag. A D02 with two 6103-030 units:

```toml
[disk_unit.1]
type = "6103-030"
image = "storage/dasd0.img"
load_source = true
serial = "0000001"

[disk_unit.2]
type = "6103-030"
image = "storage/dasd1.img"
serial = "0000002"
```

An installed system's units are its own images, raw files of 520-byte sectors as
[The DASD image's file](#the-dasd-images-file) describes; each unit's file is the unit's sector
count times 520 bytes (`6103-030`: `0xBF108` sectors, `6104-030`: `0x1D7801`).

A B10's 640 MB dual-drive feature 6106 consists of two separately addressed `6105-020`
drives, each with 625,356 sectors (325,185,120 bytes). In device location 1, the lower
drive is position 1 and the upper drive is position 5 (IBM 9404 Service Guide,
SY31-9051-2, p. 1-116). Declare them in separate `[disk_unit.1]` and `[disk_unit.5]`
tables. A B10 with OS/400 V2R3M0 IPLed from its original raw images with `6105-020`
units at positions 1 and 5, `6100-015` units at positions 2 and 3, and position 1
as the load source.

`config DIR --disk-unit N=TYPE` adds a unit to a machine directory and makes its blank image.
A type with one model in the catalog can be named alone (`--disk-unit 5=6105` selects
`6105-020`). `init DIR --blank-image N` makes a unit's missing image again at the unit's size.

### The tape unit

`[tape] type` names the MFIOP's tape unit: `6335-001`, `6341-001`, `6343-001` or `6378-001`, on any
model. The unit is a feature of the CISC MFIOP, not of its model, and `init` declares the model's
own. A `6378-001` reports the *QIC525 write format it writes; a `6343-001` reports *QIC1000; the
others report *QIC2GB. A cartridge saved on one type restores onto a machine that holds that type: a
D02 that installs from a V2R3 distribution tape written on a 6343 declares

```toml
[tape]
type = "6343-001"
serial = "0000000"
```

## The System/38

`[machine] image = "s38"` is a System/38 that IMPLs from its media; `image = "s38-toy"` is a flat
image placed at real 0 and started. Both run on the IMPI processor as a System/38 behind the
System/38's channel; the machine is described in [s38.md](s38.md). `init --model S38` declares a
toy:

```sh
solstice init toy --model S38
cp program.img toy/s38-toy.img
solstice boot toy --ipl D --no-panel
```

```toml
[machine]
model = "S38"
feature = ""
main_store = 2
environment = "hardware"
image = "s38-toy"
image_file = "s38-toy.img"

[iop]
type = ""

[station."0.0"]                # the system console
device = "3179-2"
port = 2323
```

An `s38` machine is the toy's declaration with `image = "s38"`, no `image_file`, a `[tape]` for
the 3430, a `[work_station_controller."OU"]` for each work station controller and a
`[work_station."OU-UU"]` for each 5250 display or twinax printer on one.  `init --model S38`
writes it, with a WSCE at OU 30 and four 3179-2s at 30-00 to 30-03 on ports 2324 to 2327 (the
first two shown; the 5256 printer at 30-31 is added by hand); `--station OU-UU=TYPE-MODEL:PORT`,
`--work-station-controller OU=WSC|WSCE`, `--remove-station OU-UU` and
`--remove-work-station-controller OU` change them
([running.md](running.md#solstice-init)):

```toml
[machine]
model = "S38"
feature = ""
main_store = 8
environment = "hardware"
image = "s38"

[iop]
type = ""

[station."0.0"]                # the system console
device = "3179-2"
port = 2323

[tape]
type = "3430"

[work_station_controller."30"]
type = "WSCE"

[work_station."30-00"]
device = "3179-2"
port = 2324

[work_station."30-01"]
device = "3179-2"
port = 2325

[work_station."30-31"]
device = "5256-1"
output = "printers/30-31"
```

The System/38's rules:

| key | rule |
|---|---|
| `[machine] model` | `S38` |
| `[machine] image_file` | the toy's flat image, relative to the declaration: an IMP program whose first bytes are its control address table, its objects named V=R. An `s38` machine has none: it IMPLs from its media |
| `[machine] main_store` | 1 to 32 MB, the System/38's V=R window; the toy's default is 2 |
| `[machine] environment` | `hardware` |
| `[iop] type` | empty: the System/38 has no IOP |
| `[station."0.0"]` | the system console, the one `[station]`; no printer |
| `[work_station_controller."OU"]` | an `s38` machine's work station controller at transmit OU `OU` (hex: 30, 32, 70, 72, B0, B2, F0, F2), up to four: `type` `WSCE` (32 stations, the default) or `WSC` (20). Declare each one CPF varies on; a toy has none, and no other machine takes the table |
| `[work_station."OU-UU"]` | an `s38` machine's 5250 display: on the declared work station controller at transmit OU `OU`, unit address `UU` (decimal, 00..31, the device description's WSCADR xx; 00..19 on a WSC); `device` a display the machine presents (`5251-11` by default), `port` its TN5250 listener's, apart from every other listener's ([The work stations](s38.md#the-work-stations)); or a twinax printer: `device` a printer (`5256-1`), `output` its jobs' folder and no port ([Printers](s38.md#printers)); a toy has none, and no other machine takes the table |
| `[tape]` | an `s38` machine's tape unit, `type = "3430"` (OU X'52') or `"3410"` (OU X'15'): the one the reel goes on; none on a toy |
| the AS/400's controllers (`[workstation_controller]` and the rest), `[disk_unit.N]`, optical drive, LAN card | none: the disk drives and the diskettes are the machine directory's files, the work station controllers the `[work_station_controller]` tables' |

**The media.** An `s38` machine's media are files in its directory; you supply IBM's (the System/38
5381 Service Library diskettes, the CPF 5714-SS1 distribution tape as a SIMH `.tap`).

| file | what |
|---|---|
| `storage/diskettes.json` | what the 72MD diskette drive holds: each place, `M1.1`-`M1.10` and `M2.1`-`M2.10` (the magazines' slots) and `S1`-`S3` (the I/O slots), and the ImageDisk file (`.imd`) its diskette is; the system writes to that file. The alternate IMPL reads M1.1. `solstice media DIR --diskette` changes it ([s38.md](s38.md#changing-diskettes)) |
| `storage/62PC1.img` | 62PC drive 1, the load source; made at the boot when missing (an unformatted drive, sparse) |
| `storage/62PC2.img` | 62PC drive 2 (OU 51), only when the file exists; an empty file is a new drive |
| `storage/62PC3.img`-`storage/62PC6.img` | 62PC drives 3 to 6 (OU 91, D1, 10, 50), each only when its file exists; an empty file is a new drive |
| `storage/9332-C0.img`, `storage/9332-C1.img` | a 9332 model 400's two actuators (OU C0, C1) and its I/O processor (OU 96), only when one of the files exists; either declares both, an empty or missing one is a new actuator |
| `storage/9332-C2.img`-`storage/9332-CF.img` | further 9332s, two actuators each (C2 and C3, ... CE and CF), on strings 1 and 2 behind the same I/O processor, declared the same way ([s38.md](s38.md#more-than-one-unit)) |
| `storage/9335-C0.img`, `storage/9335-C1.img` (and on to `9335-CF.img`, and `9335-E0.img` to `9335-EF.img` for strings 3 and 4) | a 9335 model B01's two actuators in the 9332's place, and further 9335s, declared the same way; the machine configuration record must name the 9335 ([s38.md](s38.md#the-9335)). With both pairs of files the machine has the 9332 |
| `storage/3370-C0.img`, `storage/3370-C1.img` (and on to `3370-CF.img`) | a 3370 model 1's two actuators, A and B, on string 1 of the processor's file attachment (OU C0, C1; no I/O processor), and further 3370s, a drive at an even OU and the next, on strings 1 and 2 (C0-CF); only when one of a drive's files exists, either declaring both, an empty or missing one a new actuator. The machine configuration record must name them ([s38.md](s38.md#the-3370)). An OU a 9332's or 9335's files hold is theirs |
| `storage/3370-2-C0.img`, `storage/3370-2-C1.img` (and on to `3370-2-CF.img`) | a 3370 model 2's actuators, declared the same way; its MCR entries are A12 or B12. A drive with files of both models is set aside |

**The IPL.** `--ipl` names the two rotary switches of the System/38's panel, left then right, in
hex, then `M` when the panel's maintenance mode switch is on: `20` the alternate IMPL from the
Service Library diskette (SM1), `20M` the same in service mode (SM1's CE menus), `50` the IMPL
from the load-source drive and a normal IPL, `52` the IMPL and the alternate IPL from the diskette in
slot M1.1 (the CPF install). A toy IMPLs its image file: `--ipl D`. `--tape TAP` mounts the declared tape
unit's reel (the 3430's or the 3410's); `solstice media DIR --tape load TAP` and `--tape eject` change it while the machine runs.

**Not here.** Snapshots, the debugger (`[debug]`) and `--resume` are refused. The panel's controls
at run time are in s38.md ([The operator/service panel](s38.md#the-operatorservice-panel)).

## The bus

The machine has one SPD bus with one I/O processor on it, and the declaration names the units
that hang from that I/O processor.  The bus is bus 0 under the simulator environment and bus 1
under the hardware environment, and the I/O processor is bus unit 1; neither number is a key of
the declaration
([The bus](architecture.md#the-bus)).  Which unit is the load source is the boot's: `--ipl D`
reads the tape unit when a cartridge is loaded, else the optical unit; `--ipl A`, `--ipl B` and `--ipl C` read the load-source disk unit (C its B copy).

## The units and their keys

Without `--chassis`, `init` declares the reference 9401-150: model 150, processor feature 2270,
128 MB of main store as two 64 MB cards, and these units on its SPD bus, in the order of the
IOP's Resource Scan Table:

| # | role | type | key | serial | what it is for |
|---|---|---|---|---|---|
| 1 | IOP | 6756 | `0xFFFF0000` | -- | the I/O processor whose Resource Scan Table reports the rest; its row also carries its I/O VPD entry (bus priority 3, line length 0x40, capability 0xD5) |
| 2 | workstation controller | 266C-001 | `0x00FF0000` | -- | the twinax workstation controller the stations hang from |
| 3 | display 0.0 | 3179-2 | `0x00000000` | -- | the system console, at port 0, switch setting 0, served to a TN5250 client on port 2323 ([The twinax stations](#the-twinax-stations)) |
| 4 | printer 3.0 | 3812-1 | `0x03000000` | -- | the printer at port 3, switch setting 0, its jobs into `printers/3.0` ([Printers](#printers)) |
| 5 | disk controller | 6607-050 | `0x01FF0000` | 1000000 | the disk controller |
| 6 | disk unit 1 | 6607-050 | `0x01010000` | 1000001 | the load source, 4062 MiB: the machine's DASD image (`storage/dasd0.qcow2`) |
| 7 | optical controller | 6320-002 | `0x02FF0000` | 2000000 | the optical controller |
| 8 | optical unit | 6320-002 | `0x02010000` | 2000001 | the disc in the drive; the load source of a D IPL from disc |
| 9 | tape controller | 63A0-001 | `0x03FF0000` | 3000000 | the tape controller |
| 10 | tape unit | 6380-001 | `0x03010000` | 3000001 | the quarter-inch cartridge tape unit; the load source of a D IPL from a SAVSYS tape |

and each further twinax station and printer `init` is told of ([The twinax stations](#the-twinax-stations)).
`--remove-printer 3.0` takes the printer out, `--station 0.0=TYPE-MODEL:PORT` names another console,
and `--remove-station 0.0` leaves the machine with no console on the cable.
The reference includes the tape drive a 9401-150 ships with; with no cartridge the drive is
simply empty, and `--remove-tape` takes the controller and the unit out.  A 9401-150 reports
its tape unit with a blank type, so `[tape] type = "-001"` (a blank CCIN) is accepted.  The IOP
answers each resource's Read VPD by the local name the resource's table entry carries (its key);
the tape unit's record is the one that declares the densities the unit writes and reads
(*QIC2GB written; *QIC525, *QIC1000 and *QIC2GB read), which the system checks on every tape
open.

Every key is derived from the unit's role and place, in the 16-bit form (unit-address format 0,
a 16-bit address; a twinax station's format 1), the reference machine's:

| unit | key |
|---|---|
| IOP | `FFFF0000` |
| workstation controller | `00FF0000` |
| disk controller | `01FF0000` |
| disk unit N | `01NN0000` |
| optical controller, unit | `02FF0000`, `02010000` |
| tape controller, unit | `03FF0000`, `03010000` |
| LAN adapter, port | `E0FF0000`, `E0010000` |
| twinax station P.S | `PPSS0000` |

A real IOP sends the 32-bit form (the IOP keyed `FFFFFFFF`, every controller `K0 FF FF FF`, the
units' entries in format 2 with a 32-bit address), and this machine does not use it: measured on
V4R5, a fresh install under it never lists its disk units.  No disk unit in the 32-bit form is
ever selected as the load source ("A disk could not be selected to be the load source"), and with
the disk units left in the 16-bit form the installed system shows its disk controller with no
disk unit under it, on every IPL.  The LAN card needs no part of it: in the 16-bit form the
system reads the adapter and its port, lists them beside every storage resource, and the line
varies on and carries traffic.  In the 16-bit form a twinax station at port 1, 2 or 3 and
switch setting 1 has the key of the first disk unit, the optical unit or the tape unit, and a key
two units carry is refused, naming both: move the station.  `[log] bus_trace = true` also writes
the IOP's own lines to the trace log: each Read VPD and the resource it names.

## Disk unit models

A disk unit's type selects the model, one of these (any other is refused when the declaration
is read). `init --disk-unit N=TYPE` declares unit N by type or by type and model. A CISC type
named alone selects its sole catalog model when it has one. Otherwise the default model is 030
on CISC and 050 on RISC. Each further `--disk-unit` adds a unit of its own number. With more than
one, `--load-source N` names the load source ([More than one disk unit](#more-than-one-disk-unit)).

```sh
solstice init small --disk-unit 1=6606       # 6606-050, 1.97 GB
solstice init mymachine                      # 6607-050, 4.19 GB: the reference machine's
solstice init big --disk-unit 1=6717         # 6717-050, 8.59 GB
solstice init bigger --disk-unit 1=6718      # 6718-050, 17.55 GB, behind a 6717 controller
solstice init biggest --disk-unit 1=6719     # 6719-050, 35.16 GB, behind a 6717 controller (V5R1 and later)
solstice init two --disk-unit 1=6607 --disk-unit 2=6718 --load-source 1   # storage/dasd0.qcow2, storage/dasd1.qcow2
```

| type | sectors | capacity | DASD image | minimum release |
|---|---|---|---|---|
| `6602-050` | `0x1EC000` | 1.03 GB | 999 MiB | V4R1 |
| `6606-050` | `0x3AA000` | 1.97 GB | 1,905 MiB | V4R1 |
| `6607-050` | `0x7D0000` | 4.19 GB | 4,062 MiB | V4R1 |
| `6713-050` | `0x1000000` | 8.59 GB | 8,320 MiB | V4R1 |
| `6714-050` | `0x20B0000` | 17.55 GB | 16,997 MiB | V4R3 |
| `6717-050` | `0x1000000` | 8.59 GB | 8,320 MiB | V4R3 |
| `6718-050` | `0x20B0000` | 17.55 GB | 16,997 MiB | V4R4 |
| `6719-050` | `0x4180000` | 35.16 GB | 34,060 MiB | V5R1 |

**The minimum release** is the earliest release of the operating system that has the type: a
measured install (6607, 6713, 6714, 6719), the vendor's sales configurator (6717, 6718), or V4R1,
the earliest release the machine runs (6602, 6606).  The machine does not check it: a
declaration may name any unit in the table, and which units suit the release it will run is the
user's choice.  A release that does not have a unit's type treats it as a unit of an unknown
type.  The machine refuses only a CISC unit on a RISC machine and the other way round
([the CISC machine's units](impi.md)).

Every model has the same sector: 520 bytes, an 8-byte header and 512 bytes of data.  That is the
sector size the disk controller reports, the two buffer lists (headers, then data) it transfers,
and what the DASD image holds, sector after sector; the models differ only in their sector count.
The count is the capacity the licensed internal code's own table gives the unit's type and model,
which is the capacity the system uses whatever count the controller reports, so a larger disk is
a larger model.  The capacity column is the data the system can use, sectors x 512 (the service
tools show it in megabytes); the DASD image holds sectors x 520 bytes.

### The DASD image's file

A DASD image is a qcow2 file (QEMU's format, version 3, uncompressed) or a raw one (the unit's
bytes in order, a sparse file of the unit's size); the machine reads which from the file's first
bytes, never from its name.  `init` and `--blank-image` make qcow2 images and name them so
(`storage/dasd<N-1>.qcow2`, as does `init --from` for a disk it writes from a snapshot); an image
an earlier `init` named `dasd<N-1>.img` is used as it is, whatever its format.  In both the unit's
bytes are the same stream, each 520-byte sector at `sector x 520`, so `qemu-img convert -O raw`
and `-O qcow2` turn one into the other and the machine boots either.

A qcow2 image keeps the unit in clusters of 64 KiB: one is stored only once something other
than zeros is written in it.  A blank image costs the host its tables (a few hundred KiB), zeros
written over what reads as zeros cost nothing (the clear of the whole unit when the service
tools format it), and a cluster a write leaves all zeros -- a blank page written over one that
held data, when the rest of its cluster is zeros too -- is released: the file is cut short when
the clusters at its end go, and a later write takes a released cluster first.  Sectors of 520
bytes and pages of 4,160 do not line up with clusters, so the first write to a cluster stores the
whole 64 KiB; on an installed system that costs about 3% over a sparse raw image.  A qcow2 image
also keeps snapshots of the disk in its own snapshot table ([Snapshots](running.md#snapshots-and-problem-packages)),
which `qemu-img snapshot -l` lists and `-d` deletes.

The machine refuses, naming why, a qcow2 image it cannot use: one with compressed clusters
(compression is not supported yet: `qemu-img convert -O qcow2` writes it uncompressed), an
encrypted one, one with an external data file or extended L2 entries, one whose refcounts are
other than 16 bits, one marked corrupt (`qemu-img check -r all` repairs it), and one over a
backing file: what lies below a DASD image is zeros, so the backing file's bytes would read as
blank (`qemu-img convert -O qcow2` writes the chain as one standalone image).  The image's dirty
bit is set only while a change to its tables is under way, and cleared at the change's end: an
image marked dirty -- a run stopped in the middle of a change, or a change failed part way -- is
read, but not booted (nor written at all) until it is repaired: `solstice dasd repair IMAGE`,
`qemu-img check -r all IMAGE`, or a snapshot resumed in its place
([`solstice dasd repair`](running.md#solstice-dasd-repair)).  So is an image that is
not marked dirty but counts a cluster in use short of its tables, as a host crash leaves one.

### The disk controller

The disk controller is `[disk_controller]`.  `init --disk-unit` declares it as the disk unit's
own type, except for a 6718 or a 6719, which it puts behind a 6717: the licensed internal code has
no disk controller of either type.  With several `--disk-unit`, the controller is the load
source's type unless any unit is a 6718 or a 6719, which puts the whole set behind a 6717.  A
declaration names the controller as it likes.  What is known of the 6718's and the 6719's
pairings:

| controller | disk unit | result |
|---|---|---|
| 6718 | 6718 | the licensed internal code installs (a D IPL), but an A IPL from the disk stops before its first reference code |
| 6717 | 6718 | V4R4: OS/400 installs, and an attended B IPL of the installed system reaches the Main Menu; the service tools show 17548 MB |
| 6607 | 6718 | V4R5: the licensed internal code installs, and a B IPL's service tools show 17548 MB |
| 6717 | 6719 | V5R1 and V5R2: OS/400 installs; WRKDSKSTS shows unit 1, type 6719, 35165 MB |

### More than one disk unit

Each disk unit is its own table, `[disk_unit.N]`, N its unit number on the disk controller from
1 to 126, keyed `0x01NN0000` (`NN` `01` to `7E`), with its type and its DASD image, a
path relative to the declaration; two units naming one image are refused.  Exactly one says
`load_source = true`: the disk an A, B or C IPL reads.  The machine declares it to the system by the
load-source flag of that unit's Resource Scan Table entry on an A, B or C IPL; on a D IPL the flag
is on the optical or tape unit, and the install writes the licensed internal code to the disk the
system picks for itself: with units 1 and 2 blank it picked unit 1 (controller 1, device 1)
whichever unit was the load source, and with a system already on unit 2 it picked unit 2.  So
`load_source` names the disk the licensed internal code is on:
unit 1 for a machine installed with a unit 1, or another unit that carries an installed system
(an A IPL of a V4R5 system whose disk is unit 2 of two reaches IPL or Install the System as unit
1 does).  An A, B or C IPL whose load source carries no licensed internal code while another unit
does is refused, naming that unit.

```toml
[disk_controller]
type = "6717-050"

[disk_unit.1]
type = "6607-050"
image = "storage/dasd0.qcow2"
load_source = true

[disk_unit.2]
type = "6718-050"
image = "storage/dasd1.qcow2"
```

`init --disk-unit 1=6607 --disk-unit 2=6718 --load-source 1` declares these and makes one blank
image per unit,
`storage/dasd0.qcow2` and `storage/dasd1.qcow2`; `init` refuses a 127th unit before it makes anything.  `info` lists
each unit and its image with whether a running machine holds it.  Every unit's image must exist
when the machine boots: a missing one is refused with the unit's number and path, and the
refusal names `solstice init DIR --blank-image N`, which makes that one blank.  The system sees
the units as the service tools show them: the load source and the non-configured units an
operator adds to an auxiliary storage pool.

A unit's key's second byte is its device number, and the system reads only `00` to `7E` as one:
`7F` names no device, which orders before every device, so a licensed internal code install can
take it as its load source; `80` to `FE` read as another unit's number; `FF` is a controller's
own.  So the unit numbers stop at 126.  The machine's own check of the units it puts on the bus
holds to the same rule -- a disk, optical or tape unit in unit-address format 0 or 1 whose key
has a second byte above `7E` is refused -- and to the system's Resource Scan Table of at most 258
entries, one per unit, which a chassis file stays within.

## The twinax stations

The workstation controller's twinax devices are declared as the system addresses them: each
display is one `[station."P.S"]` table, `P` the controller's port (0 to 7) and `S` the switch
setting (0 to 6), the address on that port's cable -- the port number and switch setting a
display device description shows.  `0.0` is the system console; a machine that declares no `0.0`
has no console on the cable.  `init` declares one on every built-in chassis, the reference
9401-150 and the CISC models alike: a 3179-2 at `0.0` on TCP port 2323.  `--station 0.0=...`
puts another display in its place, and `--remove-station 0.0` makes a machine with no console.
Each station has a `device`, a display of the catalog below as its
terminal type spells it without the `IBM-` prefix (`"3477-FC"`, `"3179-2"`), and a `port`, the
TCP port its TN5250 listener binds on each `[listen]` address; both are required.
`init --station P.S=TYPE-MODEL:PORT` declares one.  `text_assist = true` says the station's
client does Text Assist, the text data stream OfficeVision/400's editor uses: the station then
takes the editor's Read Text Screen for the client to answer, where a station without it rejects
it and the editor ends ([Text Assist](console.md#text-assist)).

```toml
[station."0.0"]                # the system console
device = "3179-2"
port = 23000

[station."1.0"]
device = "3477-FC"
port = 23001
text_assist = true             # its client does Text Assist (OfficeVision/400's editor)
```

Every station is its own display on its own listener: a client of `1.0` must announce that
station's terminal type, sees that station's screen and "System not available" prompt, and keys
to that station alone.  The console alone keeps what the run watches -- the AS/400 logo panel,
the console's read, the front panel's CONSOLE row; the other stations' events go into the
operator log as `TWINAX` lines that name the station.

The system is told each station by one Resource Scan Table entry under the workstation
controller.  With automatic configuration on, it creates a display device description at the
station's port and switch setting and activates the device on its own LU number,
`7 x port + switch setting` ([the workstation controller](architecture.md#the-workstation-controller)).
The entry's key and its unit-address width and format follow the controller's form
([The units and their keys](#the-units-and-their-keys)): `0xPPSS0000`, 16-bit, format 1, under a
controller keyed `0x00FF0000`; `0x00PPSS00`, 32-bit, format 2, under `0x00FFFFFF`.  V4R4 and V4R5
read both forms alike.  A device the system configured earlier stays in its configuration after
the declaration stops naming it; the system goes on activating it, and the controller answers
that no display is there to take its data, as a powered-off display does.

The display is one 5250 driver for every station; what differs between them is data, one row
each in the display catalog (`crates/solstice-devices/src/stations.rs`): the device type and
model the station reports to the system when it asks (the Query Reply), and whether the station
has a 27 x 132 alternate presentation space.  The stations are the single-byte terminal types
RFC 1205 lists, with the screen sizes it gives them, and one it does not list, the 3476-EA:

| device | the station reports | presentation spaces |
|---|---|---|
| `3477-FC` | 3477 FC | 24 x 80 and 27 x 132 |
| `3477-FG` | 3477 FG | 24 x 80 and 27 x 132 |
| `3180-2` | 3180 2 | 24 x 80 and 27 x 132 |
| `3179-2` | 3179 2 | 24 x 80 |
| `3196-A1` | 3196 A1 | 24 x 80 |
| `5292-2` | 5292 2 | 24 x 80 |
| `5291-1` | 5291 1 | 24 x 80 |
| `5251-11` | 5251 11 | 24 x 80 |
| `3476-EA` | 3476 EA | 24 x 80 (inferred: nothing gives the 3476 a 27 x 132 space) |

The Resource Scan Table carries the model right-aligned and zero-filled to three characters
(`0FC`, `002`).  That pairing is established for the 3477-FC; for the other eight it follows the
same rule and is inferred.  The 5555 stations are double-byte (DBCS) displays and are not
modelled.  A device the catalog does not hold is refused, naming the station and listing the
catalog.  A TN5250 client of a station must announce its terminal type, `IBM-<device>`
(`IBM-3477-FC`, `IBM-3179-2`), or it is refused
([the client's terminal type](console.md#the-clients-terminal-type)).  What a 24 x 80 station
does with the system's Clear Unit Alternate is in [the console](console.md#the-display).

### A display another program runs

A display on the cable of a twinax controller that runs its own code can be another emulator's,
one that runs the terminal's own firmware:

```toml
[twinax_controller."3"]

[twinax_station."3.0.0"]
port = 5251
link = "twinax"
```

The station's `port` then listens, on each `[listen]` address, for that program instead of a
terminal.  The program connects and takes the cable itself, by the protocol TWX1: the line device
sends it each message of frames whole and waits for the station's answer.

* The listener speaks TWX1 only, to one program at a time; a terminal or a TN5250 client cannot
  use it.
* While no program is connected, the station does not answer, as a display that is switched off.
  A program that takes more than 500 ms to answer is disconnected, and may connect again.
* `device` is not used, and the display is not drawn or traced here.
* `link` is for a display: a printer with it is refused.  `init` and `config` do not write the key.

The controller and its other displays are in
[the CISC machine's description](impi.md#how-you-use-it).

### Printers

A station may be a printer: `[printer."P.S"]` with `device = "3812-1"`, the IBM 3812 model 1,
a page printer, or `device = "5225-1"`, the 5225 model 1, a continuous-form line printer, and an
`output` folder (relative to the declaration) that its print jobs go into, one text file
each.  `init` declares one at `3.0` on the built-in chassis, with `output = "printers/3.0"`, and
a 5225-1 at `1.0` on a B10 (`--remove-printer 1.0` takes it out);
`--remove-printer 3.0` takes it out, as `--remove-tape` takes out the tape unit.  `--printer
P.S[=TYPE-MODEL]` declares a printer with `output = "printers/P.S"`: at `3.0` it is that printer,
its model named, and at any other address a further printer beside it (`--printer 1.0` makes two).
A file named with `--chassis` declares its own printers.

```toml
[printer."3.0"]
device = "3812-1"
output = "printers/3.0"
```

The system configures a printer device at the station's port, and prints to it once a writer is
started on it.  Each spooled file is one job, a file named by a number that continues across
runs (`000001.txt`, `000002.txt`, ...), and beside it the SNA Character String data the system
sent, as sent (`000001.scs`).  The system sends each spooled file as one SNA chain, however
long, and a job is that chain: it starts with the chain and ends with it (or where the writer
releases the printer, if it stops in the middle).  The short chains the system sends before a
spooled file, its page set-up, are part of the job that follows them.  Its text file grows a page
at a time as it prints and is whole when the job ends, with the `.scs` beside it.  The text is
the page as a line printer puts it
on paper: new lines, positions and tabs, a form feed between pages; the SCS formatting commands
(fonts, densities) are left out.  The operator log records each job as `PRINTER` events.

## The listen addresses

`[listen] addresses` lists the IP addresses every socket of the machine binds: each display
station's TN5250 listener, and the control port, on `[listen] control_port` -- `0` unless
declared, a port the host chooses, which the session names in `control.port`: the front panel,
the commands and any other client operate the machine there ([The control port](control.md)).  The list is `["127.0.0.1"]` unless the
declaration names others, so by default only a client on the same host can attach.  To attach
clients from other hosts, bind every interface (`0.0.0.0`; `::`, which on most hosts takes IPv4
too) or interfaces by their own addresses; IPv4 and IPv6 addresses mix (`["127.0.0.1", "::1"]`).
A host name is refused, and so is an address of every interface beside an address it already
covers.  `init` writes the default with both alternatives commented out beneath it, and
`config --config` writes it back the same way:

```toml
[listen]
addresses = ["127.0.0.1"]      # every socket: 127.0.0.1 = this host only
# addresses = ["0.0.0.0"]      # every interface: other hosts reach the stations and the control socket
# addresses = ["127.0.0.1", "192.168.1.20"] # this host, and one interface by its own address
```

Neither asks for a password: whoever reaches a station's port gets that station's screen and
keys, the console's included, and whoever reaches the control port can operate the machine (a
run says so in its operator log when the control port is bound beyond the loopback address).
Bind beyond `127.0.0.1` only on a network you trust, or put the ports behind a firewall or an SSH
tunnel.  An address this host does not have, or a
port already in use, ends the boot before the IPL with the station, the address and the port
named.

The debugger's endpoints are the `[debug]` table's (`gdb_listen`, `api_listen`; a CISC machine's
`console_listen`), on the loopback address unless it also says `allow_remote = true`
([debugger.md](debugger.md#declaring-a-debugger), [the CISC machine's](debugger.md#the-cisc-machines-debugger)).

## The LAN port

A 2723 LAN card is one `[lan]` table: the adapter and its port, two resources of one card,
in the 16-bit form like every other unit (the adapter keyed `E0FF0000`, its port `E0010000`):
nothing else is re-keyed ([The units and their keys](#the-units-and-their-keys)).  The system
shows them as a LAN adapter and its Ethernet port, and a line described on the port varies on
([The LAN port](architecture.md#the-lan-port)).  `init --ethernet TAP` declares it.

```toml
[lan]                          # the adapter and its port: one card
type = "2723-001"
tap = "sol0"                   # the host TAP interface its frames go to
create = true                  # make it at power-on, remove it at stop (needs CAP_NET_ADMIN)
host_address = "10.99.0.1/24"
```

The card carries one serial, written as the system shows it: the plant, a dash and the
seven-character sequence (`serial = "10-4000000"`).  The IOP reports the sequence in each unit's
resource entry and the plant in its vital product data; a serial with no plant shows plant 00.
Their part number is the 2723's own, `0000099G9681`, which the IOP reports in the same vital
product data: it is not a key of the declaration.  The system's resource detail shows both as a
real 2723 shows them: type-model 2723-001, the serial, the part number.

Under the hardware environment (`[machine] environment = "hardware"`) the LAN card may be a 2617
instead: `[lan] type = "2617-001"` declares a 2617 LAN IOP, a card of its own at bus card
position 3 beside the IOP, with its own resources -- the IOP, its adapter and its Ethernet port,
all `2617-001` (`CC01`, `LIN02` and `CMN03` on the V4R4 measured) -- and none in the IOP's table.  An
Ethernet line on the port varies on as on the 2723's ([The 2617 LAN
IOP](architecture.md#the-2617-lan-iop)).  Its wire is declared and opened as the adapter's, on
every host.  The simulator environment is refused, since the system walks no bus for cards there.

```toml
[lan]                          # the 2617 LAN IOP, bus card position 3
type = "2617-001"
tap = "sol1"                   # the host TAP interface its frames go to
```

On Windows the port's wire is a TAP-Windows6 adapter, `[lan] tap`, and the modes (`shared`,
`host-only`, `bridged`) are Windows' own networks around one (`solstice0` unless `[lan] tap` names
another), set up once by an administrator: [The LAN port on Windows](windows-networking.md).

On FreeBSD the port's wire is a tap(4) interface, `[lan] tap`, attached or made as on Linux.
Its control device is `/dev/<name>` (a renamed interface's is the link devfs makes to its
`/dev/tapN`), opened by one process at a time.  Attaching as a user other than root needs the
interface made once, `net.link.tap.user_open` set and the device given to that user.  tap(4)
takes the interface down, and drops its addresses, at each last close of its device -- every
time the machine stops -- so set `net.link.tap.up_on_open`, which brings it up at the next open,
and keep the host's address on a bridge the tap interface is a member of:

```sh
# as root
sysctl net.link.tap.user_open=1 net.link.tap.up_on_open=1   # and in /etc/sysctl.conf
ifconfig tap0 create                                         # cloned_interfaces="tap0 bridge0"
ifconfig bridge0 create inet 10.99.0.1/24 addm tap0 up       #   and ifconfig_bridge0 in /etc/rc.conf
chown $USER /dev/tap0                                        # a devfs.rules(5) rule keeps it
```

`create = true` makes the interface by opening its device, so it needs root and a name `tapN`;
the machine marks it transient, and it is destroyed when the machine stops.  The link is the
interface's flags: `ifconfig tap0 down` takes it down, and a frame the port sends then is dropped
by the driver and counted as the link down.  An interface cannot be destroyed while the machine
holds it (`ifconfig tap0 destroy` waits for the machine to stop).

On Linux, the port's wire is a host TAP interface, `[lan] tap`.  With `tap = ""` the port still varies on:
what the system sends is dropped and nothing arrives.  There are two ways to have the interface:

* **Attach** (`create = false`, the default): the interface exists already, made once by the
  user who runs the machine, and outlives the run.  Attaching to an interface you own needs no
  privilege; its address, bridge or routing are its owner's to set, so `host_address` is refused
  here.

  ```sh
  sudo ip tuntap add dev sol0 mode tap user $USER
  sudo ip link set sol0 up
  ```

* **Create** (`create = true`): the machine makes a non-persistent interface when it powers on,
  gives its host side `host_address` and brings it up, and the interface is gone when the
  machine stops.  `host_address` carries its prefix (a lone address would be a /32, with no
  route to the system beside it) and is a host of it, not its network or broadcast address.
  Making one needs CAP_NET_ADMIN (running.md,
  [A network for the system](running.md#a-network-for-the-system)).  A name that already exists
  is refused: the machine never takes over an interface it did not make.

An interface name is one the host takes as it is.  On Linux: 1 to 15 ASCII characters, not `.`
or `..`, with no `/`, `:`, `%` or whitespace.  On Windows, an adapter's name: 1 to 256
characters, none of them a control character (`Ethernet 3` will do).

On macOS, `solstice init` declares shared NAT by default: host/gateway `192.168.251.1/24`,
DHCP pool through `192.168.251.100`, a static guest-address suggestion from the machine's
system unique ID in `.101`–`.254`, and DNS `1.1.1.1`. The suggestion is saved in
`chassis.toml` and never changes automatically on later boots (`--factory-blank`, which has no
SUID, gets a random suggestion instead). A `[lan]` section with neither `mode` nor `tap`
also uses shared NAT and the fixed `.150` address when no addresses are given. Explicit
`shared`, `host-only`, `bridged` and `none` modes stay as chosen; a custom chassis with no
`[lan]` has no LAN adapter. Choose a different subnet if the default overlaps another
network on your Mac. OS/400 requires a static address in every
mode: `guest_address` records what you must set inside OS/400; Solstice cannot set it there.
Two SUIDs can still map to the same IP. At boot, Solstice checks active shared-NAT Solstice
instances on this Mac: if another instance has reserved the configured address, it names that
machine, suggests a currently unreserved candidate, and leaves this guest's LAN unwired for that boot.
To adopt the candidate, change `guest_address` in `chassis.toml` **and** the OS/400 TCP/IP
interface address; restarting alone will not change the guest. The check cannot detect an IP
that a guest actually uses if it differs from its declaration, or a non-Solstice vmnet guest.

```toml
[lan]                          # shared NAT: host and outside networks
type = "2723-001"
mode = "shared"
host_address = "192.168.108.1/24"  # NAT gateway and subnet
dhcp_end = "192.168.108.100"    # the DHCP pool is .2 through .100
guest_address = "192.168.108.101" # static OS/400 IP: outside that pool
dns = "1.1.1.1"                # optional OS/400 DNS server
```

For a host-only network, choose a UUID that remains in the chassis file. Other vmnet guests
using that UUID join the same isolated network. This network has no DHCP, so set the guest IP
and mask inside OS/400. Leave the gateway empty unless you separately provide routing.

```toml
[lan]
type = "2723-001"
mode = "host-only"
network_id = "12345678-1234-1234-1234-123456789abc"
host_address = "192.168.109.1/24"
guest_address = "192.168.109.2"
```

For bridged networking, name a physical Mac interface and use a static address valid on that
network. The gateway and DNS server come from that network's administrator.

```toml
[lan]
type = "2723-001"
mode = "bridged"
interface = "en0"
guest_address = "192.168.1.50/24"
gateway = "192.168.1.1"
dns = "192.168.1.1"
```

`mode = "none"` declares the guest adapter with no wire. A requested vmnet mode never changes
to another mode. If macOS denies vmnet access, the boot continues with an unwired adapter and a
warning explaining the `sudo` or Apple-approved `com.apple.vm.networking` entitlement options.
Other vmnet failures stop the boot with the requested mode and cause named. The entitlement is
restricted by Apple; adding its name to a local signature alone may not grant access.

`[lan] mac` is the adapter's burned-in address.  The system reads it from the port, and a line
that names no address of its own uses it.  A line that names its own (a locally administered
address) overrides it while the line is varied on: the port sends from that address and answers
to it, and reports both, the burned-in one and the one in use (a group address or all ones there
fails the vary-on).  The line's group addresses are taken from the wire beside the port's address
and the broadcast address.  The Ethernet standard a line names does not reach the port in the
line's configuration (V4R4 sends the same bytes for each): the framing follows the SAPs the
system opens for it.  With no `mac` declared the address is the system unique ID's: the ID's six
bytes (the 12 hexadecimal digits the service tools show), with the first byte's
locally-administered bit (0x02) set and its group bit (0x01) cleared -- so it is never a vendor's
address and never a group's, and two machines with different IDs have different addresses on one
bridge.  The ID `0004AC1E8192` gives `02:04:ac:1e:81:92`; `FFFFFFFFFFFF` gives
`fe:ff:ff:ff:ff:ff`.

* A boot derives it from the unique ID in the service processor's store (`storage/sp-nvram.json`).  A
  machine made with `--factory-blank` gets its address once the service tools have written the
  ID.  An ID that `init` picks gives an address `02:04:ac:` followed by the ID's last three
  bytes.  With no ID in the store the address is `02:00:35:27:23:01`.  `info` and the port's
  attach line name the address and where it came from (declared, from the system unique ID, or
  the default).
* Copies of one machine share its unique ID, and so its derived address: on one bridge, give
  each its own `mac` (running.md, [Two systems on one bridge](running.md#two-systems-on-one-bridge)).

A group address, or an all-zero one, is refused.  `[log] lan_trace` sets how many of the port's
per-frame lines `trace.log` keeps (running.md,
[A network for the system](running.md#a-network-for-the-system)).

What the port carries: after TCP/IP starts on the line, the system hands the port IPv4 datagrams
and the port does ARP for them, answering ARP for each of the system's addresses itself; other
frames (802.2 unit data, Ethernet II of other types) pass as they are.  A line's duplex and line
speed are reported back to the system as the line sets them -- in the MAC configuration, as the
link in use, and in the adapter statistics -- and in the LAN port's end-of-run summary; a line
that names neither is reported as full duplex at 10 Mbps, as a real 2723 runs.  The operator log
says what the line sets when a line first sets it and each time it changes.  They are only
reported: the port moves frames as fast as the host and the TAP interface let it, whatever the
line names.  SNA over 802.2 link stations (APPC over the LAN) is modelled
([The LAN port](architecture.md#the-lan-port)).  A line that creates its controllers
automatically does not take the first connection attempt from a remote that has no controller:
the system declines that attempt and all its retries, and logs CPI591A; it takes the remote's
next attempt and creates the controller.  This is the system's own behaviour, the same on V4R4
and V4R5: the port hands it every attempt alike.  A command the IOP refuses is answered with the
IOP's status; one the port does not know, or one that does not hold together, stops the run,
naming it.

## The schema

`solstice config --md` prints this table; a test holds it equal to the program.

<!-- schema:begin -->
| table | key | default | meaning |
|---|---|---|---|
| (the top) | `format` | required | the machine format: one number for this file's schema and the machine directory's layout, written first by `solstice init`.  A program reads only its own format and refuses a file of another, naming both; format 2 is read by solstice 0.4.0 and later, and a machine of format 1 (no key: made before 0.4.0) is made again with `init` |
| `[machine]` | `model` | required | the system unit's model (4 characters of its VPD, e.g. "150"); "" leaves the field unwritten, which the service tools show as ***; `init` writes its machine type into a new machine's store (9406 for "810" and "820", else 9401) |
| `[machine]` | `feature` | required | the processor feature code (4 characters of the system unit's VPD, e.g. "2270"); "" leaves it unwritten |
| `[machine]` | `main_store` | required | main store, in MB: 64 MB steps up to 512 MB (as 64 MB cards), 128 MB steps up to 1024 MB, 256 MB steps up to 2048 MB |
| `[machine]` | `panel_services` | `false` | experimental physical control-panel service-function activation and notifications; off unless explicitly declared, and only with environment = "hardware" (refused under the simulator) |
| `[machine]` | `environment` | `"simulator"` | the firmware environment the licensed internal code runs under (`init` declares hardware; a file without the key is the simulator's): simulator = the simulator firmware's, whose services the machine supplies; hardware = a real system unit's: the service processor is a unit of the bus, the machine presents the hardware's I/O VPD, processor cache description and IPL source and places the vector object of hardware_model, else of model (the image profile must name one for it), its spinning idle loop is recognised, and an IPL the system asks for is carried out by the service processor within the run (simulator | hardware) |
| `[machine]` | `hardware_model` | `""` | the model whose system unit the hardware environment presents -- the vector object it places -- when it is not [machine] model's own ("" = model's, not written back; 4 characters, as model is; refused under the simulator environment).  model and feature stay what the system unit's VPD says: a machine may present the 150's system unit under another model's VPD |
| `[machine]` | `image` | `"risc-i-base"` | what the image is, and so which processor runs it and how it is placed: risc-i-base = SLIC from the install disc's or the load source's I_BASE objects, on the PowerPC AS processor; cisc-v3r2-tape = OS/400 V3R2's licensed internal code from its install tape (`boot --tape`), the IML hand-over, on the IMPI system processor, a 9402 A02 (`init --model A02` declares it; written only when it is not the default); s38-toy = a System/38 toy: the flat image image_file names placed at real 0 and started on the IMPI processor as an S/38 (`init --model S38` declares it); s38 = a System/38 that IMPLs from its media as `boot --ipl` sets the rotary switches: the alternate IMPL from the Service Library diskette in slot M1.1 (storage/diskettes.json), or the IMPL from the 62PC's SCA directory page (storage/62PC1.img) (risc-i-base | cisc-v3r2-tape | s38-toy | s38) |
| `[machine]` | `image_file` | `""` | the flat image of an s38-toy machine (relative to this file; `init --model S38` names s38-toy.img): an IMP program whose first bytes are its CAT, placed at real 0 |
| `[iop]` | `type` | required | the IOP's type, "CCIN-model" ("6756": CCIN 6756, a blank model) |
| `[iop]` | `serial` | `""` | the IOP's serial, seven characters |
| `[workstation_controller]` | `type` | required | the twinax workstation controller's type ("266C-001"); required when a station or printer is declared |
| `[workstation_controller]` | `serial` | `""` | its serial |
| `[station."P.S"]` | `device` | required | a display at twinax port P (0..7), switch setting S (0..6), as its terminal type spells it without the IBM- prefix ("3477-FC", "3179-2"); "0.0" is the system console.  A machine with no 0.0 has no console on the cable |
| `[station."P.S"]` | `port` | required | the TCP port its TN5250 listener binds on each [listen] address; a client must announce the station's terminal type, IBM-<type>-<model> |
| `[station."P.S"]` | `text_assist` | `false` | its TN5250 client does Text Assist: the station takes the 5250 text data stream (OfficeVision/400's editor) and arms its Read Text Screen for the client |
| `[printer."P.S"]` | `device` | required | a printer at twinax port P, switch setting S: "3812-1" or "5225-1" |
| `[printer."P.S"]` | `output` | required | the folder its jobs go into, one text file each (relative to this file; `init` names printers/P.S) |
| `[work_station_controller."OU"]` | `type` | `"WSCE"` | an s38 machine's work station controller at transmit OU OU (hex: 30, 32, 70, 72, B0, B2, F0, F2; up to four): "WSCE", 32 display stations at unit addresses 00..31, or "WSC", 20 at 00..19.  Declare each controller CPF varies on |
| `[work_station."OU-UU"]` | `device` | `"5251-11"` | an s38 machine's display or printer station on the work station controller at transmit OU OU (hex: 30, 32, 70, 72, B0, B2, F0, F2), unit address UU (decimal, 00..31: the xx of the device description's WSCADR): a display as its terminal type spells it without the IBM- prefix ("5251-11", "5291-1", "5292-2"), a printer as its type and model ("5256-1"; 5256, 5224, 5225, 5219, 4214, 4224, 4234, 3812) |
| `[work_station."OU-UU"]` | `port` | required | the TCP port its TN5250 listener binds on each [listen] address; a client must announce the station's terminal type, IBM-<type>-<model>.  A printer has none |
| `[work_station."OU-UU"]` | `output` | `""` | a printer station's folder, where its jobs go, one text file and its raw SCS each (relative to this file); the key makes the station a printer, which takes no port.  Two printers do not share a folder |
| `[communications_line."OU"]` | `protocol` | `"sdlc"` | an s38 machine's communications line at transmit OU OU (hex, 20 to 27: the LINNBR of CPF's CRTLIND; its receive OU is eight above), a line of the communications IOC the VMC can vary on.  "sdlc" is the only protocol |
| `[communications_line."OU"]` | `line` | `""` | the line's far end: "" none (a frame written goes nowhere and every poll ends with the idle time-out), or "udp ADDRESS:PORT [PEER:PORT]" -- the line carried on the serial pseudowire over UDP, this end on ADDRESS:PORT, the far end (another machine's line, Meridian, an SDLC station) at PEER:PORT, or whichever sends first when PEER:PORT is not given; or "meridian" -- the line to Meridian in this run, as [meridian] describes (no socket between them) |
| `[twinax_controller."C"]` | `keymap` | `"mac"` | an A02's or F02's 2661 twinax workstation controller, or a B10's 6140, that runs its own code (the system loads it at the IPL), in bus card position C (2..15; one controller): 2 takes the built-in workstation function's place -- its display 2.0.0 is then the system console, and no [station] or [printer] is declared -- any other is a card beside the built-in function.  keymap: how its displays' terminals' keys are read, "mac" (the 5250 keys a laptop lacks on Option), "pc" (on Alt), or a keymap file relative to this file |
| `[twinax_station."C.P.A"]` | `device` | `"3179-2"` | a display or a printer on the cable of the twinax controller at card position C, port P (0..7), address A (0..6), as its type and model spell it: a display "3179-2" (color), "3196-A1", "3180-2", "5251-11"; a printer "5225-1", "3812-1", which prints into printers/C.P.A/printer.txt in the machine's directory, a numbered file once idle for 30 s.  `config --station C.P.A=TYPE:PORT` declares a display, `--printer C.P.A=TYPE` a printer |
| `[twinax_station."C.P.A"]` | `port` | `a display's: required` | the TCP port a display's terminal listener binds on each [listen] address: a plain terminal (telnet), not a TN5250 client -- the controller's own code drives the display.  A printer has none |
| `[twinax_station."C.P.A"]` | `link` | `none` | "twinax": the display is another program's, an emulated terminal that runs its own firmware.  The station's `port` listens, on each [listen] address, for that program instead of a terminal: it takes the cable itself (protocol TWX1: each message of frames out, the station's answer back), and `device` is not used.  A display only; the display is not drawn or traced here, and `init`/`config` do not write the key |
| `[listen]` | `addresses` | `["127.0.0.1"]` | the IP addresses every socket of the machine binds -- each display station's TN5250 listener and the control socket: 127.0.0.1 = this host only; 0.0.0.0 = every IPv4 interface; or interfaces' own addresses.  Whoever reaches a station's port has that station (the link asks for no password), and whoever reaches the control socket can operate the machine: it asks for none either |
| `[listen]` | `control_port` | `0` | the control socket's TCP port, on each [listen] address: what the panel, the commands and a manager connect to.  0 = any free port, which the session names in sessions/<stamp>/control.port |
| `[disk_controller]` | `type` | required | the disk controller's type ("6607-050"); required with a disk unit.  `init --disk-unit` declares it from the units |
| `[disk_controller]` | `serial` | `"1000000"` | its serial |
| `[disk_unit.N]` | `type` | required | disk unit N on the disk controller (N = 1..126; its resource key is 0x01NN0000, NN 01 to 7E): its type, "CCIN-model" ("6717-050") |
| `[disk_unit.N]` | `image` | required | the DASD image the unit is (relative to this file; `init` names storage/dasd<N-1>.qcow2); `solstice boot` IPLs only DASD images that exist, and the unit writes through |
| `[disk_unit.N]` | `load_source` | `false` | the load-source disk unit: the one the system record names and an A, B or C IPL reads (its Resource Scan Table entry carries the load-source flag).  Exactly one unit carries it, any unit.  A D install writes the licensed internal code to the disk the system picks -- one that already carries it, else unit 1 -- so name the disk it is on |
| `[disk_unit.N]` | `serial` | `"1" + N, 7 digits` | its serial ("1000001" for unit 1) |
| `[optical_controller]` | `type` | required | the optical controller's type ("6320-002"); declared with [optical] or not at all |
| `[optical_controller]` | `serial` | `"2000000"` | its serial |
| `[optical]` | `type` | required | the optical drive's type ("6320-002") |
| `[optical]` | `serial` | `"2000001"` | its serial |
| `[tape_controller]` | `type` | required | the tape controller's type ("63A0-001"); declared with [tape] or not at all |
| `[tape_controller]` | `serial` | `"3000000"` | its serial |
| `[tape]` | `type` | required | the tape unit's type ("6380-001"; "-001" is a blank CCIN, as the reference 9401-150 reports its tape unit) |
| `[tape]` | `serial` | `"3000001"` | its serial |
| `[lan]` | `type` | required | the LAN card's type ("2723-001"): the adapter and its port, two resources of one card; "2617-001", a LAN IOP of its own (a CISC model's LAN card; on a RISC model under the hardware environment); "2625-001", OS/400 V2's LAN IOP (a CISC model only) |
| `[lan]` | `tap` | `""` | Linux TAP or FreeBSD tap(4) interface; required without a vmnet mode. Empty gives the guest port no wire |
| `[lan]` | `create` | `false` | make the TAP interface at power-on and remove it at the stop (needs CAP_NET_ADMIN; on FreeBSD root, and a name tapN); false = attach to one that exists |
| `[lan]` | `mode` | `""` | macOS vmnet mode: shared NAT by default, host-only, bridged or none; omitted with no tap means shared on macOS |
| `[lan]` | `interface` | `""` | physical host interface, required in bridged mode (for example en0) |
| `[lan]` | `network_id` | `""` | UUID of an isolated host-only network; the same ID joins its other guests |
| `[lan]` | `guest_address` | `""` | static IPv4 address to configure in OS/400; required for vmnet |
| `[lan]` | `dhcp_end` | `""` | last address in vmnet's DHCP pool; shared mode's static guest address must be above it |
| `[lan]` | `gateway` | `""` | the physical network's gateway in bridged mode, for OS/400 |
| `[lan]` | `dns` | `""` | DNS server to configure in OS/400; optional when name lookup is not needed |
| `[lan]` | `host_address` | `""` | Linux or FreeBSD TAP host address with create; macOS shared/host-only host address and prefix ("192.168.251.1/24") |
| `[lan]` | `mac` | `""` | the adapter's address, six hex bytes separated by colons; "" = the system unique ID's six bytes with the locally-administered bit set, or 02:00:35:27:23:01 when the service processor holds no ID |
| `[lan]` | `code` | `"stand-in"` | whose code a 2617 LAN IOP runs: stand-in = the emulator's own port in the card's place; own = the card's own code on the card's processor, its ROM taken from the user's V3R2 install tape (`init --lan-code-from TAP` fetches it and sets this) (stand-in | own) |
| `[lan]` | `serial` | `""` | the card's serial: seven characters, optionally after a plant and a dash ("10-4000000") |
| `[mfiop]` | `rate` | `4` | the 2507's pace when it runs its own code: card seconds per second of the machine's time, 1 to 16 (1 = the card at its own pace).  The whole card runs faster -- its processor, panel, timer and devices keep their own ratios --, its real-time clock keeps the machine's time |
| `[mfiop]` | `code` | required | whose code a 9404 B10's 2507 MFIOP runs: stand-in = the emulator's service processor and MFIOP in the card's place; own = the card's own program from the machine's media on the card's processor, the emulator standing in for the card's ROM and its control panel (no file of the user's is needed).  Required in [mfiop]; with no [mfiop] the card runs its own code when the panel's firmware is in the machine's storage, the stand-in otherwise (stand-in | own) |
| `[mfiop]` | `line_speed` | `9600` | the speed of the line on the 2507's 6152 Comm Adaptor (EIA-232 / V.24) when the card runs its own code, in bits a second of the card's time, 600 to 19200 (with [mfiop] rate above 1 the line runs that much faster in the machine's time, as the rest of the card does) |
| `[mfiop]` | `line` | `""` | the far end of the line on the 2507's 6152 Comm Adaptor when the card runs its own code: "" nothing; "udp ADDRESS:PORT [PEER:PORT]", this end of a line to another machine's 6152 port, Meridian or an SDLC station program (its frames and signals as datagrams over UDP; a lost one is a frame lost on the line), the two ends peers (without PEER, the far end is whoever sends first); "meridian", Meridian in this run, as [meridian] describes (no socket between them) |
| `[mfiop]` | `panel` | `"stand-in"` | what the 2507's control panel is when the card runs its own code: stand-in = the emulator's stand-in for the panel, which needs no file; image = the panel's own processor on the user's firmware image in the machine's storage (`init --panel-rom FILE`) (stand-in | image) |
| `[mfiop]` | `rom` | `"stand-in"` | what is in the place of the 2507's ROM when the card runs its own code: stand-in = the emulator's stand-in for it, which needs no file; image = the user's ROM image in the machine's storage (`init --mfiop-rom FILE`), run as the card's own start-up and services (stand-in | image) |
| `[meridian]` | `line` | `none` | [[meridian.line]], one table each line that goes to Meridian in this run: Meridian's own line keys (name, station, tap / dlsw = true / snusnu, cp, lu, own, other, role, status, commands), its machine the machine's line: "mfiop" (the 6152's, [mfiop] line = "meridian") or a System/38 line's transmit OU ("22", [communications_line."22"] line = "meridian"); two naming one machine are the stations of a multipoint line.  Relative status and commands files are the session directory's; the log is the session's meridian.log |
| `[meridian]` | `dlsw` | `none` | [meridian.dlsw]: the data link switch for the lines with dlsw = true (listen, peers, window), as Meridian's [dlsw] |
| `[meridian]` | `lan` | `none` | [[meridian.lan]]: an Ethernet whose stations reach far ones through the switch (name, tap, stations, remotes), as Meridian's [[lan]] |
| `[meridian]` | `snusnu` | `none` | [meridian.snusnu]: the snusnu concentrator for the lines with snusnu = "NETID.NAME" (url, host, token or token_file -- relative to this file, insecure), as Meridian's [snusnu] |
| `[meridian]` | `summary` | `none` | [meridian.summary]: the summary of every line (file, json -- relative to the session directory -- and http), as Meridian's [summary] |
| `[clock]` | `source` | `"host"` | what the time base follows: host = the host's wall clock (the processor runs no faster than rate, its time base never ahead of the wall, and an idle request sleeps the host); instructions = the retired-instruction count, so a run reproduces instruction for instruction (host | instructions) |
| `[clock]` | `rate` | `51200000` | the time base's declared rate, in ticks per second; must divide 4,096,000,000, the time-of-day clock's rate.  On the IMPI processor (a CISC image) with source = instructions: instructions per guest second, any rate above 0; undeclared there, 1000000 (1 µs an instruction) |
| `[clock]` | `tod_start` | `"host"` | where the time-of-day clock starts: host = the host's clock when the machine is built; an ISO date and time (YYYY-MM-DD[THH:MM[:SS]]) pins it; or a raw 0x value in TOD units (0x0 = zero) |
| `[clock]` | `decrementer` | `"time-base"` | what the decrementer counts: time-base = time-base ticks; instructions = retired instructions (time-base | instructions) |
| `[clock]` | `fast_forward` | `"refused"` | the operating system's timer fast-forward: refused = turned away at its entry, so every timer waits for the time base; allowed = it runs (refused | allowed) |
| `[clock]` | `idle_advance` | `true` | an idle request (the dispatcher asking to be woken at a deadline) advances the time base to that deadline; false = the processor runs on until it arrives |
| `[clock]` | `idle_wait_max` | `0.02` | with source = host, the longest one idle request sleeps the host, in seconds; refused with any other source |
| `[clock]` | `idle_jump_max` | `unset` | with source = instructions, the longest one idle request advances the time base, in guest seconds, above 0 (a system left waiting for the operator otherwise leaps months: an idle jumps to its next timer, however far); unset, the source's default: 0.1 s on the IMPI machine, the declared 2^34 ticks on the PowerPC AS machine |
| `[clock]` | `service_processor_ticks` | `true` | the service processor's battery clock keeps what the system writes to it -- across IPLs, standby and runs: the offset from the host's wall clock the system's last time-of-day write set is kept in storage/sp-nvram.json, and every write is said in the operator's log -- and tracks the host's wall clock (under a pinned tod_start it advances with the machine's time and each IPL starts from the pin); false = it answers the instant the machine was built |
| `[log]` | `trace` | `false` | the trace log (sessions/<stamp>/trace.log) takes lines while the machine runs: tracing is opt-in.  false = none of them: only the stop's dump and STOP block are written into it, when the run ends, so a machine left running writes no trace volume and its stop is still on record.  The other [log] keys that set trace lines apply only with it true; the operator log and events.jsonl are written either way.  Boot flags: --trace, --no-trace |
| `[log]` | `level` | `"quiet"` | the logs' volume: quiet samples the per-command dumps and counts what it leaves out; verbose prints every line.  Boot flag: --log-level (quiet | verbose) |
| `[log]` | `wall_clock` | `true` | each line of the operator log begins with the local date and time; false = the seconds since the run started and the instruction count only.  Boot flags: --wall-clock, --no-wall-clock |
| `[log]` | `bus_trace` | `false` | the trace log carries a line per I/O command the bus answers and the IOP's own lines; false = only the bus's notable events.  Boot flags: --bus-trace, --no-bus-trace |
| `[log]` | `sp_trace` | `false` | on the IMPI machine, the trace log carries every message the service processor answers and every transfer between its storage and main store; false = only its notable events.  A PowerPC AS chassis that declares it is refused |
| `[log]` | `lan_trace` | `"quiet"` | how many of the LAN port's per-frame trace lines are written: silent none, quiet the first 8 of each kind, verbose every one.  Boot flag: --lan-trace (silent | quiet | verbose) |
| `[log]` | `twinax_trace` | `"quiet"` | on the IMPI machine, how many of the twinax line's per-poll trace lines are written: silent none, quiet the first 8 of each kind and after them every line whose station answers its poll otherwise than last time, verbose every one.  A PowerPC AS chassis that declares it is refused.  Boot flag: --twinax-trace (silent | quiet | verbose) |
| `[log]` | `show_hidden_input` | `false` | the operator log shows what is typed into a nondisplay field (a password); false = **MASKED**.  Boot flags: --show-hidden-input, --no-show-hidden-input |
| `[log]` | `keep_state_at_stop` | `false` | every stop but the instruction cap writes the machine's whole state into the session (stop.state, about the size of main store), which a later `panic` against the stopped machine packages; it holds what main store held, passwords typed since the IPL among it |
| `[log]` | `ring` | `32` | on the IMPI machine, how many of the last instructions retired the stop dump lists (each with its address, bytes and task); 1 to 65536.  A PowerPC AS chassis that declares it is refused |
| `[snapshots]` | `keep` | `0` | after each snapshot, the oldest snapshot packages beyond this many (by the instant each was taken, the manifest's taken time with its taken_offset, so a change of the clocks does not reorder them; then the step; never the one just written) are removed from storage/snapshots, with the disks copied beside them and the disks their qcow2 images' snapshot tables keep for them; 0 keeps every one.  No other table entry is dropped: one with no package in storage/snapshots is warned of |
| `[debug]` | `gdb_listen` | `""` | the debugger's GDB remote protocol endpoint, "ADDRESS:PORT" ("127.0.0.1:0" = any free port, named in sessions/<stamp>/gdb.port); "" = none.  With gdb_listen and api_listen both "" the run has no debugger, whatever the other keys say, and nothing of it is built.  An address beyond the loopback needs allow_remote.  docs/debugger.md |
| `[debug]` | `api_listen` | `""` | the debugger's native JSON endpoint, "ADDRESS:PORT" (named in sessions/<stamp>/debug.port, its token in debug.token), which `solstice debug DIR` talks to; "" = none |
| `[debug]` | `access` | `"read"` | what a client may do: read = read, break, step and pause; checkpoint = also save and restore checkpoints; write = also write registers and memory, which taints the run (DEBUG-TAINTED in its STOP block and packages) (read | checkpoint | write) |
| `[debug]` | `allow_remote` | `false` | an endpoint may listen beyond the loopback address, and the native endpoint takes connections from other hosts.  A debugger reads, and can change, all of guest memory and the GDB remote protocol has no authentication: reach it through a trusted tunnel |
| `[debug]` | `checkpoints` | `""` | the directory checkpoints and the disk overlays under them are kept in (relative to this file), with access checkpoint or write; "" = no checkpoints.  From the first checkpoint saved the guest's disk writes go only to the overlays; disk_writes says what becomes of them when the run ends.  Each checkpoint is a package `init --from` resumes in a later process |
| `[debug]` | `token_file` | `""` | a file (relative to this file, mode 0600) the native endpoint's token is read from when it exists and written to when it does not, beside the session's debug.token; needs api_listen |
| `[debug]` | `disk_writes` | `"discard"` | what becomes of the guest's disk writes under the checkpoints' overlays when the run ends: discard = removed, the DASD images keep what they held at the first checkpoint saved (the run's checkpoints stay resumable); keep = folded into the same DASD images; new = written as a new machine directory, disk_writes_to (the images are not changed).  keep and new need checkpoints (discard | keep | new) |
| `[debug]` | `disk_writes_to` | `""` | the new machine directory disk_writes = "new" writes (relative to this file; absent or empty); "" with discard and keep |
| `[debug]` | `console_listen` | `""` | a CISC machine's debugger, "ADDRESS:PORT": a command line over TCP (any line-oriented client: one command a line, each answer ending with a line holding a single `.`; `help` lists the commands).  Breakpoints, exception traps and watchpoints pause the processor at an instruction boundary; the debugger and its client stay across the re-IPL.  "" = none.  An address beyond the loopback needs allow_remote.  The PowerPC AS machine's debugger is gdb_listen and api_listen |
| `[debug]` | `console_commands` | `[]` | the commands the CISC machine's debugger runs before the first instruction (the breakpoints a run needs from its start, say), their answers in the operator log; needs console_listen |
| `[debug]` | `implicit_svl` | `["CLFMF2", "CSFMF2", "CVLFPD", "CVSFPD"]` | the IMPI processor's delegated forms (CLFMF2, CSFMF2, CVLFPD, CVPDLF, CVPDSF, CVSFPD) that take their implicit SVL -- the routine at the SVL table entry of the opcode does the work -- instead of being computed by the emulator; [] = all computed.  The default routes the float-to-packed conversions, whose routine keeps a zero result's sign, and the float power, whose routine differs from the emulator's, which follows the manual.  On a System/38 only a declared list routes.  A PowerPC AS chassis that declares it is refused |
| `[debug]` | `on_fatal` | `"stop"` | what a fatal stop does: stop = the run ends, its STOP block and stop dump written; debugger = the debugger holds the machine where it stopped for a postmortem, and the run then ends as it would have.  The CISC machine: a guest check stop, a machine check, a bus or IOP stop, an instruction not implemented, a task that can never run, a path the architecture lacks; its debugger listens on console_listen, or on any free loopback port when it is "" (named in the session's console.port either way), and `q` or `kill` ends the run.  The PowerPC AS machine: the guest's attn, an interrupt with no delivery vector, an emulator fault, a hang; its debugger on gdb_listen and api_listen, or on any free port when both are "" (named in the session's gdb.port and debug.port), a step is refused, and continue or detach ends the run.  The System/38 toy machine has no debugger.  Boot flag: --debug-on-fatal (stop | debugger) |
<!-- schema:end -->
