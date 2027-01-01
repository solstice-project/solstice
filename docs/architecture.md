# Architecture

solstice is one program, `solstice`, built from the crates in `crates/`, in three layers.  The
**machine** is the hardware: the PowerPC AS processor and main store, the layer that delivers its
interrupts and schedules its deadlines, the service processor with its control panel, and the
SPD bus with its IOP, the IOP's controllers and their units.  The **environment** is what an
operating-system image was built to be run under, where the modelled hardware does not yet
supply it: the image placed in main store, and the answers at the image's own sites; it is the
one crate that knows which image is running.  The **system** is the machine declared and
operated: the declaration, power-on, the run loop, the console, the front panel, the sessions
and the command line.  The machine and the system know no operating-system image.

```mermaid
flowchart TB
    commands["<b>the operator's commands</b><br/>init · info · config · boot · plugin · pluginpanel · panel · media · snapshot · panic · dis<br/><i>solstice, solstice-system: cli.rs, boot.rs</i>"]
    system["<b>the system</b>: declare, operate, observe<br/>the declaration, power-on and the run, the sessions,<br/>the console's listeners, the front panel's port<br/><i>solstice-system</i>"]
    environment["<b>the environment</b><br/>the image placed in main store,<br/>the answers at the image's own sites<br/><i>solstice-environment</i>"]
    media["<b>the media</b>, read without a machine<br/>the install disc, the load source,<br/>the image profile and its role table<br/><i>solstice-media</i>"]
    viewers(["<b>front panel viewers</b><br/>pluginpanel, panel DIR, the window"])

    commands -- "boot, plugin, pluginpanel run it<br/>panel, media, snapshot, panic ask it" --> system
    system -- "places the image through" --> environment
    environment -- "reads" --> media
    media -- "reads a DASD image (raw or qcow2) through" --> disks

    subgraph machine ["the machine"]
        cpu["<b>processor</b><br/>PowerPC AS, tags active<br/><i>solstice-cpu-ppcas</i>"]
        mach["<b>interrupt delivery, the scheduler,<br/>the direct-store service, the clock</b><br/><i>solstice-machine, solstice-machine-ppcas</i>"]
        store["<b>main store</b><br/>its main-store cards<br/><i>MainStore, solstice-system</i>"]
        sp["<b>service processor</b><br/>the control panel: keylock, IPL type, power<br/>the battery clock, the IPL parameter block<br/><i>solstice-sp</i>"]
        spd["<b>SPD bus</b><br/>its IOMMU, rings, IPCF<br/><i>solstice-bus</i>"]
        iop["<b>IOP</b>, bus unit 1<br/><i>solstice-iop</i>"]
        subgraph controllers ["the IOP's controllers (solstice-iop)"]
            diskc["disk"]
            optc["optical"]
            tapec["tape"]
            wsc["workstation, twinax"]
            lanc["LAN port"]
        end
        subgraph units ["their units"]
            disks["<b>disk units</b><br/><i>solstice-devices</i>"]
            opt["<b>optical unit</b><br/>the disc in the drive<br/><i>solstice-devices</i>"]
            tape["<b>tape unit</b><br/>the cartridge<br/><i>solstice-devices</i>"]
            displays["<b>twinax displays</b><br/><i>solstice-devices</i>"]
            printers["<b>printers</b><br/><i>solstice-iop, jobs by printer.rs</i>"]
            wire["<b>Ethernet wire</b><br/><i>solstice-devices</i>"]
        end
        mach -- "interrupts, deadlines" --> cpu
        cpu <--> store
        mach -- "direct-store accesses" --> spd
        spd -- "DMA" --> store
        spd --> iop
        iop --> diskc & optc & tapec & wsc & lanc
        diskc --> disks
        optc --> opt
        tapec --> tape
        wsc --> displays & printers
        lanc --> wire
    end

    system -- "builds, powers on, runs" --> mach
    environment -- "places into, answers at sites in" --> store
    sp -.-|"hardware environment: bus units 0 and 1"| spd
    sp -.-|"simulator environment: at the interface's sites"| environment
    sp ---|"the panel's wire, a TCP port"| viewers
    displays --- clients(["<b>TN5250 clients</b>"])
    wire --- host(["<b>the host's network</b><br/>a TAP interface or vmnet"])

    subgraph dir ["the machine directory"]
        chassis[("chassis.toml")]
        sessions[("sessions/, current<br/>the logs, config, control.port")]
        cache[("cache/")]
        storage[("storage/<br/>dasd*.qcow2 or .img, sp-nvram.json, snapshots/")]
        printed[("printers/P.S/")]
    end

    commands -- "init makes, info reads" --> chassis
    system -- "reads" --> chassis
    system -- "writes" --> sessions
    system -- "fetches discs into" --> cache
    disks -- "write through" --> storage
    sp -- "keeps its store in" --> storage
    printers -- "a file per job" --> printed
```

Read top to bottom.  An arrow is a connection -- a wire, a bus, a request, a file written --
not a dependency; the crates' dependencies are the table below.  Beside the processor and main
store is the layer that delivers the processor's interrupts, keeps its deadlines and serves its
direct-store accesses: the bus is reached through it, and the bus's DMA lands in main store.
The service processor is drawn once and reached two ways, by the environment the declaration
names ([The environment set](#the-environment-set)): under the hardware environment it is units
0 and 1 of the bus, under the simulator environment its interface is answered at the image's
own sites.  Its control panel is the front panel's: the run serves the panel on a TCP port the
session names, and every viewer reads it there.  Each controller hangs under the IOP and each
unit under its controller, as on the real bus ([The bus](#the-bus)); the units are where the
machine meets the host: the DASD images in `storage/`, the disc and the cartridge in the drives,
a TN5250 client for each display, a file in `printers/P.S/` for each print job, the TAP
interface or vmnet for the LAN port.

The command line has eleven commands.  `init` makes a machine directory (its declaration
`chassis.toml`, and in `storage/` its DASD images and the service processor's non-volatile
store) and `info` reads one without booting it; `config` prints the schema or validates a
declaration; `boot` builds the machine the directory declares and runs it, `plugin` applies its
power and stands by, and `pluginpanel` does that with the front panel in its terminal; `panel`
attaches to a running machine's front panel and `media` changes its disc or cartridge;
`snapshot` and `panic` save a running machine's whole state; `dis` disassembles instruction
words with the processor's own decoder.  Every command but `config` and `dis` names the machine
directory first (`solstice boot DIR ...`).

| crate | what it is |
|---|---|
| `solstice` | the program: the command line with nothing added. |
| `solstice-system` | one machine, built from a declaration and operated (below). |
| `solstice-as400-panel` | a program of its own: the system unit's control panel in a window (the 9404 B10's, or the 9401-150's for a machine whose system unit is a 150), a client of a running machine's control port ([control.md](control.md)) that draws the panel from the front panel's wire and asks what the operator's presses come to. |
| `solstice-console` | the System/38 console as a client sees it: the console's buffer, fields and keyboard (`core`), the `S38-CONSOLE` protocol's records (`native`) and its telnet connection (`net`), the buffer as drawable cells, and the session that drives the console from the wire.  No I/O beyond the connection and no drawing: the terminal client `s38tn` and the window draw it. |
| `solstice-environment` | the image placed where its load table says, with the IPL declaration, the system unit's VPD, main store and the service processor's records written into it; the behaviours the image leaves to its environment (the environment set) and the roles they are answered at; the service-processor interface's methods; the I/O declarations handed to the processor during IPL; the declared patches. |
| `solstice-observe` | the observer API ([Observers](#observers)) and the stop dump. |
| `solstice-media` | what a machine is loaded from, read without a machine: the install disc (ISO 9660 or UDF, the LID directory, compressed objects, a disc compressed as `.bz2` or `.gz`), the same load source as the first file of a SAVSYS tape, the installed load source's two copies, the image's function names, and the image profile with its role table ([The image profile](#the-image-profile)).  It reads a load source on a DASD image through `solstice-devices`' image store (raw or qcow2). |
| `solstice-machine` | the machine over any processor (`Machine<P, M>`): the processor's laps, the external line and its presentation controller, the scheduler, the idle service and the clock's deadlines, the service processor, the bus beneath it, the state file.  It names no processor: what is particular to one family's machine is its model's (`MachineModel`). |
| `solstice-machine-ppcas` | the PowerPC AS machine: its model (`PowerPcAs`) -- a trap classified, decided by the stop policy and delivered, the direct-store and reserved-opcode services, the external interrupt, the instruments' holds -- and its own methods on the machine (`PowerPcMachine`: the registers by name, the translation probe, the callout sites and the data watch, the clock's PowerPC cells, the interrupt controller's register block); `Machine` is the machine the system builds. |
| `solstice-cpu-ppcas` | the PowerPC AS processor (with tags active) and its disassembler, which reads a word the way the interpreter decodes it. |
| `solstice-cpu-impi` | the IMPI processor of the CISC AS/400: its decoder, its disassembler and the processor that runs the licensed internal code ([IMPI](impi.md)). |
| `solstice-processor` | the processor as the machine sees it: the `Processor` trait -- run a budget of steps and say why the run returned, main store, its tags, the clock and its deadlines in steps, the callout deadline and stop request, a translation for the bus, disassembly, the processor's state -- the `MachineModel` trait a processor family's machine implements (what becomes of a trap, how the external line is presented, what the instruments hold), and the types they share.  It depends on nothing; `solstice-cpu-ppcas` implements `Processor`, `solstice-machine-ppcas` implements `MachineModel`. |
| `solstice-bus` | the SPD bus: its IOMMU (the TCE table its address register `0x010098` names), its rings, IPCF; under the hardware environment, the service processor's card as bus units 0 and 1. |
| `solstice-iop` | the IOP and its controllers -- disk, optical, tape, twinax workstation (with the printers on its station) and the LAN port's -- over the bus and the devices. |
| `solstice-devices` | the disk unit over its DASD image (raw or qcow2: the qcow2 engine, its snapshot table, and the debugger's copy-on-write overlays), the optical unit over its disc, the tape unit over its cartridge, the 5250 twinax display (one driver, and the catalog of the stations it can be) and a wire for the LAN port's tests (the wire itself is the host's: `solstice-host`). |
| `solstice-sp` | the service processor: its control panel (the keylock, the IPL type, every request about the processor's power), the messages it answers and the records it keeps. |
| `solstice-formats` | the formats the machine's own files are written in: TOML, JSON, SHA-256, EBCDIC, tar, the qcow2 layout and the machine's state, so that nothing depends on a crate outside this repository. |
| `solstice-host` | the host the emulator runs on: every call into its operating system -- its C library, its device files, its structures and numbers -- per family (Linux, FreeBSD, macOS, AIX, Windows) and variant (the CPU; IBM i's PASE for AIX), the LAN port's wire among them (a Linux TAP interface, a FreeBSD tap(4) interface, macOS vmnet, a TAP-Windows6 adapter), and nothing else of the workspace calls the host ([The host](#the-host)). |
| `solstice-cpu-impi` | the IMPI processor of the CISC AS/400: the decoder, the disassembler and the system processor, which runs the licensed internal code from the IML hand-over and stands in for the horizontal microcode ([The IMPI processor](impi.md#the-impi-processor)).  It implements `Processor`. |
| `solstice-machine-impi` | the rest of the CISC machine ([The CISC machine](#the-cisc-machine)): the bus, the service processor as bus unit 0 over `solstice-sp`, the MFIOP as bus unit 1 over `solstice-iop`'s controllers and `solstice-devices`' units, the IML hand-over's contract, the wait census, the snapshot and the stop dump. |

## The host

`solstice-host` is the one crate that calls into the host's operating system.  The rest of the
workspace calls its portable functions -- a file's lock and sparse extents, the terminal's mode
and size, the stop signals, the local time's offset, the user, the LAN port's wire -- and does
not ask which host it is on.

The LAN port's wire is whichever the host carries (`net::wires()`): a Linux TAP interface, macOS
vmnet, a TAP-Windows6 adapter on Windows ([windows-networking.md](windows-networking.md)).  A declaration that asks for one this host lacks is refused, saying so, on a host that
carries another; a host that carries none at all (`net::no_network()`) boots the machine with
the port declared and unwired, and says why and what would give it a wire.

The host is a *family*, chosen when the crate is built (`os/mod.rs`, the one place a family is
chosen; a family it does not know is a build error, not another family's numbers), and within
it a *variant*: Linux's CPU (x86-64 and AArch64 number the terminal one way, PowerPC another),
matched only in `os/linux/abi.rs`; AIX's IBM i PASE, which one AIX build runs on as well and
the program tells apart when it runs (`uname`: OS400; `platform::current()`).  A problem
package's manifest names the platform (`host.platform`), so a report says which it came from.
Where a family's answer differs from another's it says so in its API, rather than be made to
look the same: a file system that keeps no holes (`fs::keeps_holes`: IBM i's root), a lock
that is the process's (`fs::locks_exclude_within_process`: AIX's `flock` is `fcntl`'s, which
closing any of the process's descriptors of the file releases -- so the run's own lock file is
never opened again in its process, `session::held_here`).  Each family's structures and numbers are in its own
`os/<family>/abi.rs`, copied from that system's headers and from no other's; the Unix families
share their calls (`os/unix/`), never their numbers.

`crates/solstice-host/tests/boundary.rs` reads every other crate for what only the host crate
may say -- `std::os` (but for its C types), a foreign-function block, a choice of operating
system or CPU, a host path, a host tool, the host's user variables, `try_clone` -- and
`crates/solstice-host/boundary.allow` lists what each file may still say.  Its counts only
fall.

## The system

`solstice-system` declares, operates and observes one machine.  Each part is the one holder of
its state:

| part | modules | what it is |
|---|---|---|
| declaration | `config.rs`, `topology.rs`, `twinax.rs` | the declaration and its validation; the units on the bus with the keys derived for them; the stations on the workstation controller. |
| lifetimes | `vm/` | the three lifetimes as types: `VirtualMachine` (the machine directory, kept), `Chassis` (one run of it, an instance, from power applied until the process ends: what stays up whether or not the processor has power -- the service processor and its store, the session, the listeners, the front panel, the media the drives hold -- and standby) and `Ipl` (one span of the processor's power).  The instance serialized is its session, `sessions/<stamp>/` in the machine directory.  See below. |
| main store, the store | `chassis.rs` | `MainStore`, an IPL's: main store, its host mapping and the main-store cards it is presented as.  `NvStore`, the run's: the service processor's store, kept in the machine's `storage/` across runs. |
| clock | `clock.rs` | the time model, declared once to the processor: the time-base rate, where the time of day starts, what the decrementer counts, what an idle request does, whether the system's timer fast-forward is refused. |
| an IPL | `system.rs`, `run.rs` | the IML (the licensed internal code loaded into main store, before the first instruction), power-on, laps of the processor, the callout, work at a deadline, the stop (the one way a run stops), the heartbeat, the end-of-run reports. |
| bus | `bus.rs`, `ethernet.rs`, `media.rs` | the one SPD bus (0 under the simulator environment, 1 under the hardware's) and the declared units on it; the disk units, the optical drive and the tape unit; the LAN port's declaration and the wire the host gives it; the bus's events (a halt, a decline, a console write); the disc or cartridge changed in a running machine. |
| service processor | `service_processor.rs` | the battery clock, which tracks the host's wall clock and keeps what the system set across IPLs.  (The device itself, with the control panel's keylock and IPL type and every request about the processor's power, is `solstice-sp`'s; the run owns it and each IPL's machine holds it.) |
| console | `console.rs`, `link.rs`, `panel.rs`, `printer.rs` | the TN5250 link of each station, the operator's input, the console panels read as an operator reads them, and a twinax printer's print data. |
| front panel | `feed.rs`, `panel_feed.rs`, `metrics.rs`, `viewer.rs`, `ansi.rs`, `window.rs` | the port the panel's viewers attach to (a TCP port on each `[listen]` address, the loopback address unless declared, named in the session) and the feed of the machine's facts, its meters, what a picture of it reads from the wire, and the panel drawn in a terminal and in a window (`gtk.rs`: the host's GTK 4 and cairo, loaded when the window is asked for). |
| session | `session.rs`, `stops.rs` | one instance serialized: its directory `sessions/<start time>/` and `sessions/current`, the event stream, the configuration banner, the STOP block and the stop classes. |
| machine directory | `assets.rs`, `dasd.rs` | what one machine keeps between IPLs: its declaration (its first key the machine format), in `storage/` its DASD images (made blank -- a qcow2 image's tables only -- and formatted; read without a boot: the initialization record and the machine initialization status record), the service processor's store and the snapshots; what its printers printed, in `printers/`; the disc cache. |
| snapshots | `snapshot.rs` | the machine's state saved whole: snapshots, the problem package, and the resume. |
| observers | `observers.rs` | the observers of a run, what each armed, and their delivery. |
| commands | `cli.rs`, `boot.rs` | the command line, and the boot: a run of a machine directory, its IPLs one after another and standby between them. |

**The lifetimes.**  A real machine has three, and each is a type:

```text
VirtualMachine::open(dir)              the machine directory: declaration, DASD, the store
    .plug_in(session, ..)  -> Chassis  power applied (or Ended, when it cannot begin), logging into
                                       the session (dir/sessions/<stamp>/): the service
                                       processor, its control panel, the listeners and the front panel
                                       are up, the drives hold their media; no IPL yet
Chassis::wait()            -> Wait     standby, until the operator powers the processor on
Ipl::iml(&mut chassis, asked) -> Ipl   the IML: a machine built and the licensed internal code
                                       loaded into main store; no instruction runs.  The IPL
                                       borrows the chassis for as long as the processor has power
Ipl::execute(budget)       -> End      the guest runs, until the IPL ends:
    End::Reipl(asked)                    the service processor was asked for an IPL
    End::PowerOff                        the processor's power was removed
    End::Stopped                         the run itself stopped (its cap, the operator, a stop)
Ipl::end(Ends::Ipl | Chassis) -> StopInfo  the IPL's report, its devices released; the chassis is free
Chassis::unplug(stop)      -> Ended    power removed: the STOP block, the exit status; what the
                                       machine directory keeps -- the store, the battery clock's
                                       offset, the DASD -- remains, and the session as written
```

Every IPL of a run is built by `Ipl::iml`, the boot's as much as a re-IPL or a power-on from
standby; a build that is refused leaves the chassis as it was.  The IML is the part of the
sequence the machine does in place of the service processor's and the processor's own loading:
it places the licensed internal code and starts the processor at the boot object's entry; from
the first instruction on, the guest brings itself up and then starts the operating system.

`boot` and `plugin` begin a run of the same chassis and differ in two policies (`PowerUp`,
`AtPowerOff`): `boot` starts an IPL when power is applied and removes power, ending the run,
when the system powers off with no restart; `plugin` stands by at both, so the operator's
power on starts each IPL and a power-off returns the machine to standby.  `Asked` says who asked (the boot,
the control panel's power on, its function 03, the system by a message), and `IplType` and
`Keylock` are the control panel's selections.

The service processor belongs to the run and is shared with each IPL's machine, so the control
panel -- the keylock, the IPL type -- is reached the same way whether or not the processor has
power, and every change of the processor's power, the system's or the operator's, is asked of it.

## The reference machine

Without `--chassis` the machine is the reference 9401-150: model 150, processor feature 2270,
128 MB of main store as two 64 MB main-store cards, and ten units on its SPD bus -- a 6756 IOP;
a 266C-001 workstation controller, with a 3179-2 console at 0.0 and a 3812-1 printer at 3.0 (each
replaced or taken out by `init`'s and `config`'s edits) and the further twinax stations they name ([The workstation controller](#the-workstation-controller)); a 6607-050 disk controller and its
disk unit, whose DASD image is the machine's `storage/dasd0.qcow2`; a 6320-002 optical controller and its
optical unit; and a 63A0-001 tape controller and its 6380-001 tape unit.  configuration.md lists
them with their resource keys and serials
([The units and their keys](configuration.md#the-units-and-their-keys)).

## The CISC machine

`init --model A02` declares the CISC machine: a 9402 A02 running OS/400 V3R2 on the IMPI
processor. The declaration says
`[machine] image = "cisc-v3r2-tape"`. `boot` runs the machine on a path of its own over the same
chassis: the session, the run's service processor and its control panel, the control port, the
front panel's feed and the drives. The machine is described in [impi.md](impi.md), and the
processor on the front page of
[`solstice-cpu-impi`](../crates/solstice-cpu-impi/src/lib.rs). The parts, in this page's three
layers:

| layer | part | crate | what it is |
|---|---|---|---|
| machine | the processor | `solstice-cpu-impi` | the IMPI system processor: the instruction set, and the task dispatcher, queues, supervisor linkage, address translation and timers the horizontal microcode gave the licensed internal code ([the crate's front page](../crates/solstice-cpu-impi/src/lib.rs)) |
| machine | the laps | `solstice-machine` | the same laps, scheduler and idle service the PowerPC AS processor runs in; an empty task queue with no bus event pending is the idle |
| machine | the model | `solstice-machine-impi` | what becomes of a halt: handed back to the system with its record |
| machine | the bus | `solstice-machine-impi` | bus 0 as the processor's operation blocks reach it ([The bus](impi.md#the-bus)) |
| machine | bus unit 0 | `solstice-machine-impi` over `solstice-sp` | the service processor ([The service processor](impi.md#the-service-processor)) |
| machine | bus unit 1 | `solstice-machine-impi` over `solstice-iop` | the MFIOP with its disk unit, tape unit and twinax workstation function ([The MFIOP](impi.md#the-mfiop)) |
| environment | the image | `solstice-environment`, `solstice-media` | the IML hand-over: three loads read from the install tape or the load-source disk, and the fields written around them ([The IML hand-over](impi.md#the-iml-hand-over)) |
| system | the run | `solstice-system` | the CISC boot path: the IPLs, the re-IPL the system asks for, power, snapshots |

A boot reports what a RISC boot reports, and a stop writes the IMPI stop dump. The re-IPL, the
power rules and the reports are described in [Running one](impi.md#running-one).

## The bus

The machine has one SPD bus and one I/O processor on it.  The I/O processor is bus unit 1, in
every release measured.  The bus is bus 0 under the simulator environment, where the system
numbers the one bus it builds itself, and bus 1 under the hardware environment, where the
service processor's I/O VPD names it as the hardware does: system buses are numbered from 1,
V4R1 takes a display as a console candidate only on an IOP at system bus 1, board 0, and V4R4
and V4R5's hypervisor already addresses the bus's window as bus 1.  Neither number is
configurable.  The IOP carries every controller, and each
controller its units: drawn below is the reference machine with the console the README's
install declares, and dotted, the units a machine may add.

```mermaid
flowchart TB
    sp["<b>service processor</b><br/>the IPL parameter block:<br/>IPL type, keylock, load source = the bus, bus unit 1"]
    system["<b>the system</b><br/>takes the bus's number from the I/O VPD (hardware: 1) or numbers it 0 itself (simulator); its bus units from 1"]
    bus["<b>the SPD bus</b><br/>register window and interrupt source, keyed by the bus number"]
    spcard["<b>service processor</b>, bus units 0 and 1<br/>under the hardware environment"]
    iop["<b>I/O processor</b>, bus unit 1<br/>6756"]
    wsc["workstation controller<br/>266C-001"]
    display["display, the console<br/>3477-0FC"]
    printer["printer at 3.0<br/>3812-1: printers/3.0/"]
    dasdc["disk controller<br/>6607-050"]
    dasd["disk unit, the load source<br/>storage/dasd0.qcow2"]
    dasd2["further disk units<br/>storage/dasd1.qcow2, ... (optional)"]
    optc["optical controller<br/>6320-002"]
    opt["optical unit<br/>the disc in the drive"]
    tapec["tape controller<br/>63A0-001"]
    tape["tape unit<br/>6380-001: the cartridge"]
    lan["LAN adapter 2723-001 (optional)"]
    lanport["LAN port<br/>the TAP interface or vmnet"]

    sp -- "read at IPL" --> system
    system -- "direct-store registers, interrupts" --> bus
    sp -.-|"the same service processor"| spcard
    bus -.-> spcard
    bus --> iop
    iop --> wsc --> display
    wsc --> printer
    iop --> dasdc --> dasd
    dasdc -.-> dasd2
    iop --> optc --> opt
    iop --> tapec --> tape
    iop -.-> lan --> lanport
```

The service processor is one device in two forms.  Under the simulator environment, the
default, the system reaches it through its interface object, whose methods the environment
answers ([The environment set](#the-environment-set)), and it hands the system the IPL parameter
block before the first instruction.  Under the hardware environment it is a card on the bus,
units 0 and 1, reached as any bus unit is ([The hardware environment](#the-hardware-environment)).
Either way it is the same service processor, with the same control panel and the same store.
The printer is the workstation controller's, on the same station as the displays
([The workstation controller](#the-workstation-controller)); the LAN adapter and its port are
two units under the IOP ([The LAN port](#the-lan-port)).

* **Where the load source is.**  The machine tells the system through the IPL parameter block
  the service processor delivers before the first instruction.  The block is the same format
  for every release: it carries the IPL type, the keylock, and the load source's address, the bus
  (0 or 1, by the environment) and bus unit 1, the I/O processor.  The format is part of the engine, not of the role table.
* **Nothing is written into the system to number the bus.**  The system files its bus under the
  number it chose, looks its load source up under the number the parameter block names, and the
  two agree.
* **The bus's registers and its interrupt.**  The system reaches the bus through direct-store
  addresses; the bus number is a field of the address, so the bus's own window is the one
  the machine answers.  The bus's interrupt source is keyed by the same number.  An operation's
  end carries the I/O processor's bus unit number.
* **Which unit is the load source** is the boot's (`--ipl`): the optical
  unit on a D IPL from the install disc, the tape unit on a D IPL from a SAVSYS tape, the disk
  unit on an A, B or C IPL.  The I/O processor reports its units in its Resource Scan Table, and
  the load source's entry carries the flag.  The optical and tape units share one service on
  the storage controller, so a connection's first shared command (Report Status) binds it to
  the load-source unit when that unit is still free.
* **The optical unit reports its medium as a CD.**  V4R4 reads no disc that is reported
  otherwise.
* **The drive's tray is reported, whoever moves it.**  The system's eject (`0x5a02`) empties
  the drive and leaves the disc on the open tray; its load (`0x5a01`) takes that disc back in,
  ready at once.  Each is reported to the system by the I/O processor's Resource Alter
  (`0x0381`), the report an operator's change makes: the system's eject waits for it, and
  without it gives up after a dozen of its command timer's ticks and logs the command's failure
  over and over.  An Advanced/36 machine's IPL from the drive (`STRM36 IPLTYPE(*T1)` on V4R4)
  ejects and loads its disc twice before it reads it.  An operator's change empties the tray.
* **Interrupt records are published in order.**  A device does not publish another record on
  the bus's interrupt stack until the system's handler has written the cursor that says it has
  drained the stack.  V4R4's A IPL of an installed DASD image needs this.
* **The unit asks the system for the pages its inbound records go in.**  Ahead of its first
  inbound record (the console's +RSP(ACTLU)) the I/O processor sends a storage request (form
  0x06) and waits for the storage-available answer (form 0x07) before posting it; the pages
  the answer names are the ones it writes into, and it asks again only when they run out.
  Measured on V4R4, the A IPL of an installed image and the D IPL from the LIC disc on a
  twinax-only machine alike: the first request is answered with 15 pages, status 0, within
  80 000 steps, and no second one is sent; V4R5's A IPL answers the first the same way and a
  second, sent once TCP/IP's traffic has used the first fifteen pages up, with fifteen more.
  The answer's `+0x01` echoes the unit's requester id on V4R4 and V4R5; V4R3's leaves it zero,
  and its SLCB names fifteen pages all the same, so either is the unit's answer (any other id
  is not).  Unanswered for 50 M steps, the unit takes pages
  of its window whose head reads unused, as it did before it asked.
* **A second open of the I/O processor's control connection is the system starting over.**
  Every controller is reset and the bus forgets the IPL before -- its pages, queued records,
  op-ends owed, parked commands and connections -- before the open is answered, and the trace
  says what was forgotten.  No supported IPL does this within one run (each opens the control
  connection once); the path is pinned by unit tests.

### The workstation controller

The workstation controller carries every twinax display on one station.  The system brings up
that one station (a station-up command the controller answers with the station's id) and
activates each device on it by LU number alone: the device at twinax port `p`, switch setting
`s` is activated on SSCP-LU session `0x40 + 7p + s` and bound on the LU-LU session with `0x80`
set as well -- the console, port 0 switch 0, on `0x40` and `0xc0`.  The controller keeps a device
per LU: its display, its read, its pending aid, its keyboard lock and its system request state.
A request goes to the device its LSID names, and a session's transitions (the system-available
state, an UNBIND's or DACTLU's discard) are that device's alone.

The system learns of a display from a Resource Scan Table entry under the controller.  It reads
the device's port and switch setting from the entry's key by the entry's unit-address width
(`entry+0x1c` bit `0x20`) and format (`entry+0x1d`), and the two must agree: a 16-bit address in
format 1 carries the port and switch in the key's first two bytes (`0xPPSS0000`, under a
controller keyed `K0FF0000`); a 32-bit address in format 2, the form a real IOP sends, carries
the controller's first byte, the port and the switch (`K0PPSS00`, under a controller keyed
`K0FFFFFF`, beneath an IOP keyed `FFFFFFFF`).  The device takes its controller's form.  V4R4 and
V4R5 read either form alike; they read an entry whose width and format disagree differently --
V4R5 by the format, V4R4 by the width -- which is what this machine once sent: format 2 on a
16-bit address, so the same key named port N on V4R5 and switch N on V4R4, and V4R4 lost the
console to a second display of the console's type.  One write request can carry several PIUs: its block is several 12-byte
entries back to back, each with its own length, data count and station id, and their data
concatenated in the same order.  The system sends one when it activates several devices at once
(one ACTLU per entry), and each PIU is handled in turn.

The ACTLU response says whether the LU can take RUs (SA21-9247-06 2-23): a device with a display
attached can; an LU with none attached -- a device the system configured earlier and still
activates -- answers that it cannot, as a powered-off display does, and the system does not bind
it.  Anything else the system sends such an LU is answered and shown nowhere.

A printer is a device on the same station, told to the system by a printer entry in the table.
The system binds its LU when a writer starts on it and writes it SNA Character String data,
paced: a write that asks for a pacing response gets one, on its response or alone.  The
controller answers each write as it asks and hands it to the machine whole, and the machine
(`printer.rs`) keeps it as print jobs, one text file each.
(`printer.rs`) keeps it as print jobs, one text file each.

A keystroke reaches the controller as an event.  The console's reader thread queues the
operator's record and wakes the machine -- an idle nap in progress ends at once, as it does for a
frame on the LAN port's wire -- and at the next instruction the machine hands the record to the
display and ticks the bus, which ticks every controller on it whatever its own deadline, so the
record goes to the system on that wake.  The controller's own looks at a display whose read is
armed are a backstop: one 20,000 steps after the write that armed the read (`WS_INPUT_POLL`: it
finds a record typed ahead and already waiting in the display), then one every 1,024,000 steps
(`WS_INPUT_BACKSTOP`, 20 ms at the declared 51.2 M instructions a second) for as long as the
read stays armed.  OS/400 idles with a read armed at the console, so a look every 20,000 steps
woke an idle machine about 2,560 times a second for nothing; the backstop's looks are about 50.

Both looks are polls (`Ioa::next_poll`), as the LAN port's idle look at its wire is: the bus
ticks the controller at them, but a look owes the system nothing, so a read that stays armed does
not make the bus busy (`SpdBus::busy`).  Only a record the controller has composed and not yet
posted is a deadline (`Ioa::next_deadline`).

### The LAN port

A 2723 Ethernet adapter and its port are two units under the IOP (`lan-adapter`, `lan-port`),
whose entries take the IOP's form: the 16-bit form, format 0, under the IOP keyed `FFFF0000` (the
adapter `E0FF0000`, its port `E0010000`); an entry in the 32-bit form there is never read
([The LAN port](configuration.md#the-lan-port)).  The port's error notifications name the
port's key as their unit address.  The system shows them as a LAN
adapter and its Ethernet port, and the port's controller does nothing until a line described on
the port is varied on.

* **Its connections are told apart by activation.**  Varying the line on activates the port's
  two task layers on the IOP -- a MAC layer and an LLC layer -- and the IOP answers each
  activation with an id of its own.  The system then opens connections to those activations: a
  function connection to each layer and a data connection to the LLC layer.  An open block
  names the activation it is opened to (`+0x0e`), and the pair of counts beside it is the
  layer's pacing, not a service, so the bus routes each open to the controller that claims its
  activation.  An open on the IOP's own control connection names `0xffffffff`.
* **The port asks for the line's configuration.**  Before it answers the MAC layer's
  activation, the port asks the system for that layer's configuration, and
  answers the activation once the system has: completed, or failed when the line names an
  adapter address that is a group address or all ones, or a group list not in its form.  A
  line's `ADPTADR` other than `*ADPT` (a locally administered address) becomes the address the
  port sends from and answers to, in place of the burned-in `[lan] mac`; its `GRPADR` group
  addresses are taken from the wire beside the port's own address and the broadcast address.
  Its `ETHSTD` is not in the configuration (V4R4 sends the same bytes whichever it is): the
  framing follows the SAPs the system opens.
* **The port reports itself operational** on the LLC layer's data connection; the system
  answers by opening the MAC layer's data connection, where the port reports that layer
  operational too.  The system then opens the line's service access points (SAPs) and reads the
  MAC layer's configuration: the burned-in address (`[lan] mac`, else the system unique
  ID's), the address in use, and the line's configuration with its duplex and speed.  The line
  is varied on.  A SAP command's completion carries how many
  result records it answered, which is how the system takes the SAPs' handles and names each SAP
  by its own handle afterwards.
* **Duplex and speed are reported as the line sets them.**  The MAC configuration reports the
  line's configured `DUPLEX` and `LINESPEED`, and the link in use (there and in the adapter
  statistics) as the line names it: half or full duplex, 10 or 100 Mbps; full duplex at 10 Mbps
  when the line leaves them to `*AUTO`.  A line setting them, or changing them between
  vary-ons, is a LAN event.  Nothing else follows them: frames move as fast as the TAP
  interface takes them.
* **After TCP/IP starts** the system uses the IOP's IP assist: it names the line's interfaces to
  the port -- a list, so several interfaces on one line are each answered for, and ending one
  interface or starting it again changes only its own entry -- and hands the port whole IPv4
  datagrams, each with its next hop.  The port frames them as Ethernet II for the next hop's
  address: broadcast and multicast by rule, anything else from its ARP cache, an unknown hop by
  one ARP request that every datagram for it waits on.  IPv4 for one of the system's addresses,
  a broadcast or a multicast group goes up to the system as a datagram, naming the interface it
  matched; ICMP echo too, which the system answers.  A fragment of a datagram for the system
  goes up marked as one, for the system to put back together; a datagram longer than a frame
  carries is dropped.  Multicast is not filtered by group: every IPv4 multicast datagram in a
  group-addressed frame goes up, and the system discards what arrives for a group it has not
  joined.
* **The system's address lists are kept as the IOP keeps them.**  Besides its interfaces the
  system can name other local addresses (loopback, virtual IP), subnets to answer ARP for,
  addresses not to forward, its multicast groups and whether datagrams are forwarded; the port
  keeps each list with the IOP's bounds and answers each change as the IOP does (an address
  already listed, a delete of one not listed, a list full, a value of the wrong length are
  refused with the IOP's status).  Only the interfaces act on the wire: a datagram for another
  host, or for a local address that is not an interface, is not taken, so the system does not
  forward through the port, and ARP is answered for the interfaces only.
* **The ARP cache is the port's own**, answering ARP for each of the system's addresses.  It
  learns a station only from an ARP request or reply aimed at one of the system's addresses (not
  another station's gratuitous ARP, a sender claiming the system's address, or a group address),
  and a gratuitous ARP from a station it already holds updates that station's entry;
  it holds at most 256 stations, forgetting the one learned longest ago; an entry is good for 20
  minutes of the machine's time, after which the hop is asked for again, so a gateway whose
  address changes is learned again.  An unanswered hop is asked for once a second, three times
  in all, and then the datagrams waiting for it (at most 32 in all) are dropped and counted.
* **Other frames pass as frames.**  802.2 unit data on an open SAP and Ethernet II of any other
  type go to the wire and come up from it whole, with their headers built and stripped by the
  port.  What arrives goes up only for a SAP whose unit data a connection has claimed (HPR's SAP
  from its open; SAP 00 and AA once TCP/IP starts); for an open SAP no connection has claimed it
  is dropped and counted.  A frame longer than 1514 bytes is dropped unread.
* **IPX is not supported.**  The port runs no IPX-assist task: starting IPX fails with the
  system's own message (STRIPX's circuit ends with CPFE059, the IOP never asked), an Activate for
  a protocol the port does not serve is refused, and IPX frames from the wire are dropped and
  counted, never passed up.
* **Network management and statistics are answered with real counts.**  A value the system
  sets is acknowledged; a value it reads (get and get-next) is answered in the IOP's format and
  the completion names what was answered -- `ENDTCP` waits for that answer before it ends the
  interface.  The port keeps the adapter's counters, in their widths, at their
  places and starting over where they do: the interface's octets and frames in and out
  (unicast and not), discards and errors, which the system's SNMP agent serves as the line's
  `ifTable` entry; and the statistics performance collection reads -- the port's discards, each
  SAP's frames and bytes received, sent and discarded, each link station's LLC frame counts
  (I-frames and their bytes, RNR, REJ, SABME, DISC, DM, FRMR, retransmissions, reply-timer
  expiries, local busy) and the adapter's frames and bytes sent and received without error,
  inbound discards and carrier losses.  Counters of errors a virtual wire cannot have (CRC,
  alignment, collisions, overruns, ...) stay 0.
* **The communications trace** (`STRCMNTRC`, `ENDCMNTRC`) runs on the port: every frame it
  sends, and every frame it takes for its address -- link stations' frames included -- that the trace's direction and filters take,
  is recorded in the IOP's own record format and sent up as the trace buffer fills and when the
  trace ends.  `PRTCMNTRC` prints the frames byte for byte as the host's side of the TAP saw
  them, stamped with the machine's time.
* **Ending TCP/IP or varying the line off ends the line's state.**  Varying off closes every
  SAP, then the connections, then deactivates both layers (a deactivate of an activation already
  ended is answered as done); turning the IP assist off, closing the last SAP or closing its
  connection ends the IP assist (the addresses, the ARP cache and the datagrams waiting for
  one), so nothing answers for the system's addresses until they are named again.  The line
  varies off and on again, and TCP/IP restarts on it.
* **The link is the TAP interface's**, and the adapter finds it gone by its
  sends.  The wire's reader reads the interface's state ten times a second -- down, without
  carrier, or enslaved to a bridge that is down -- and a write the interface refuses as a downed
  one does says so at once.  The adapter does not poll the link: a frame sent while it is down is
  lost, and the fifth in a row fails the adapter, which tells the MAC layer's connections, stops
  sending and receiving, and fails every send after with its failure code.  The system fails the
  line on it (`WRKCFGSTS` shows it recovery pending), closes its SAPs and its connections and
  opens the LLC layer's data connection again to restart it; the port restarts the adapter on
  that open -- reporting it operational, as at the first vary-on, when the link is back, and its
  start failed when it is not.  Until then a connection to the LLC layer is answered as the
  IOP answers it with its MAC closed.  The IP assist keeps the system's interfaces through the
  restart (the system does not name them again) and forgets its ARP cache.  A line varied on
  without a link fails its start the same way.  The link coming back does nothing by
  itself: the system's recovery, or its operator, restarts the line.
* **The wire** is a host TAP interface on Linux or vmnet on macOS.  On Linux the system
  opens or makes the TAP interface; the port takes its descriptor over, reads and writes it,
  and drops it when the devices are released.  A reader thread queues what the host sends (at most 1024 frames; one more is lost
  and counted) and wakes the machine: a frame arriving ends an idle wait, so a quiet line costs
  the machine nothing and asks for no timer.  While frames flow the port looks at the queue every
  2,000 ticks of the bus's clock, until eight looks in a row find nothing; a look takes 16
  frames (64 when the last took all it could) and never leaves the system more than 32 records
  it has not taken.  While no SAP is open the port discards what arrived rather than deliver it
  stale when the line varies on.  A frame that does not hold together (a short header, an IPv4
  header whose lengths disagree) is dropped and counted, never read past.  With no
  `[lan] tap` on Linux, or `[lan] mode = "none"` on macOS, the port runs with no wire.
  Vmnet is polled without the TAP reader's wake callback.  The run's end reports the port's counters: its
  commands, frames in and out, dropped, ignored and lost, the ARP outcomes and the wake-ups.

A command the IOP refuses is answered as the IOP answers it -- its status and its response, and
nothing changed -- and the run goes on: a parameter it does not take or an address list's
refusal, a statistics request it refuses, a SAP registration naming no open SAP, a link-station
command on a station closed or not connected (the system logs such a refusal and recovers the
station or the line).  An ARP-cache request to resolve an address is answered as the IOP
answers it: at once when the address is held (or refused when the IP assist is off or the
request comes from an address not the system's), otherwise once the address answers ARP or the
retries run out; for the system's own address it is the system announcing itself, a gratuitous
ARP that resolves at once.  A command the port does not know halts the run, naming its
connection and its bytes, as every controller's does -- and so does one that does not hold
together (a block of the wrong length, a list that runs short), and one it knows in a form it does not
support (an ARP-cache operation other than resolve, re-verify, delete or flush, a MIB or statistics answer
larger than the room the system offers, a trace whose frame record does not fit one upward page,
an XID or TEST from a SAP rather than a link station).  A MIB or statistics request the port
has no room to answer halts it rather than have it guess a status; the system offers room
enough.

* **SNA runs over 802.2 LLC type 2 link stations, and the port runs the LLC.**  For a
  controller on the line (an APPC controller with `LINKTYPE(*LAN)`) the system opens a link
  station, names the remote adapter and SAP, and hands the port its XIDs and its path
  information units; the port does the rest of the 802.2 procedure itself -- connect and
  disconnect (SABME, UA, DISC, DM), numbered I-frames with acknowledgement, the window, busy
  and reject, polling on its reply and inactivity timers, the retries -- and answers TEST and
  the IEEE 802.2 XID on its own (also to the null and the global SAP).  The system's commands
  that wait on the remote station (an XID, a connect, a disconnect, I-frames until they are
  acknowledged) are answered when the remote answers.  The system's path information units
  are cut into FID2 segments on the way out, and received ones come up whole, put back
  together from their segments.  The system's local busy (it can take no more I-frames) is sent
  as RNR and its end as RR, and the remote station's busy is told to the system as it changes.
  HPR's network-layer packets go as unnumbered information from its SAP to the remote's, sent
  by the link station that names the remote (held while that station is busy or polling), and
  arrive on its SAP as they came.  An XID or a SABME from the remote is a request the port
  sends the system, which answers it (the XID response it wants sent; whether to take the
  connection): the request names storage in its own page for the answer, as the IOP's bus
  transport does.  A remote that calls in gets a station the system then takes over.  A
  station parameter that asks for the port's default timer or retry count (`0xff`) gets a
  declared one, 1 s and 8 retries; the system sends every value itself.
  Between two emulated systems, V4R4 and V4R5, display station pass-through runs over an
  APPC controller with `LINKTYPE(*LAN)`.

The line's state lives in the port, not in a snapshot, so a snapshot waits while a line is
varied on.  The machine attaches one LAN adapter, a 2723, or a 2617 LAN IOP in its place.

### The 2617 LAN IOP

Under the hardware environment the LAN card may instead be a 2617, a LAN IOP of its own with
one Ethernet port (`[lan] type = "2617-001"`, [configuration.md](configuration.md#the-lan-port)).
It is a card at bus card position 3 beside the IOP, which is card 1, and the system finds it by
its slot walk: the card is present there, and the system numbers it with a unit of its own (4
on V4R4 and V4R5), enables it and installs it over that unit -- a message wrap, IPL message `0x01`, the
GLD (the card names the communications IOP's base program, `A1000000`), the load steps the
system moves the program in with, and the card's OLC after the last.  Its BUIP reports the type
`2617`.  The system then opens the card's own control connection on its unit and reads its
Resource Scan Table: the IOP (`FFFFFFFF`), its adapter (`00FFFFFF`) and its port (`00000000`), the
adapter and the port in the 32-bit form, format 2, all `2617-001`; the system names them as it numbers its resources (`CC01`,
`LIN02` and `CMN03` on the V4R4 measured).

* **The card shares the bus.**  The ring, the TCE window and the pages the system gives are the
  bus's; the card's opens go only to its own controller, the op-ends of the requests rung to it
  carry its unit, and the records it sends name its unit as their sender.
* **Its port is the CISC machine's 2617**: the same Acme LLC and MAC the system activates by
  program (`A1000049` the MAC, then `A1000040` the LLC), each asking for its configuration with
  GetConfig on the control connection, the same records once the line is up
  ([The 2617 LAN IOP](impi.md#the-2617-lan-iop)).  The RISC system activates the MAC itself
  before the LLC, so the LLC does not ask for it.
* **Its state is saved**: the unit the system gave the card, whether it is enabled and loaded,
  and the port's state.

## The image profile

The machine never names IBM's code.  Where it must act at a site in the placed image -- the
service processor's interface methods, the I/O declarations' readers, the static-directory gate
-- the site is a ROLE, and the role table (`crates/solstice-media/roles/roles.toml`, data) says
how the site is found: the function it is in (a name from the image's own traceback records,
found in whichever placed object keeps it: a nucleus may be split over several objects) and the
RULE that recognises the site by the shape of the function's code (`solstice-media`,
`site_rules.rs`).  The same table carries the image's layout: the load table, the boot control
block's slots, the installed load source's directories, and the copy's description of itself
(where its code executes is read from that description, not declared).  It is the one file
in the repository allowed to name the image.

Once per placement, after the copy is placed and its function names are read, the machine
derives every site from the copy (`profile.rs`, `Resolver::derive_all`): the trace's
`-- HOOKS: determining functional simulator hook attachment points` line gives the count and the
time (the operator's log has it as a `RUN` event), and one `SITE|` line per role gives the
address, the rule and the operands read there.  A rule reads no release's instruction words.  It
matches a shape -- "the entry past the function's TOC load", "a global reached through the table
of contents and tested for null", "the environment-mode test that, when the byte is zero, reads
the IPL type" -- and reads the operands the machine uses at the site off the same instructions:
the register a delivery reads, a field offset, a table-of-contents slot.  They are read per
placed copy, so the A and B copies, whose table-of-contents layouts differ, each get their own
(the IPL parameters' slot the static-directory gate follows is one of them).  The rules and their
parameters are listed at the head of `roles.toml`.

A rule finds exactly one site in its function, or the run stops before the first instruction
with the role, the function and every candidate named.  It never guesses.  A role's name must
name exactly one function in the placed image; one found in more than one object stops the run
with each object named.  A row that names an object, or a key the table does not know, is
refused.  The shapes allow what different compilers emit for the same code: a field beyond a
16-bit displacement reached through a base register (`addi` then `ld`), a table-of-contents load
scheduled ahead of the compare it serves, unrelated tests between a guard and the call it
guards.  The entry past the TOC load (`lis r2`, or `oris r2,r13`) is itself a counted shape: the
prologue's TOC load is the one not next to a call or branch (a TOC load before one is the
target's, after a call it is the restore), and a leaf with no TOC load is entered at the first
word of its code after any words of primary opcode 0 -- leading data that mixes those with other
words gives more than one candidate, and the leaf has no entry.  The derivation needs no cache of
its own: the function names it reads are cached by the digest of each placed object.

### Releases

| release | what is measured |
|---|---|
| V4R5 | D IPL from the install disc to the AS/400 logo panel, the licensed internal code install, the OS/400 install, and A or B IPL of the installed system to Sign On; C IPL (manual and normal) to the interactive device exerciser's sign-on and, signed on, its main menu |
| V4R4 | D IPL from the install disc to the AS/400 logo panel, the licensed internal code install, the OS/400 install (an A IPL) to the Main Menu, an A IPL of the installed system to Sign On, and an attended B IPL to the Main Menu; A or B IPL of the installed licensed internal code to the dedicated service tools panels; C IPL (manual and normal) to the interactive device exerciser's sign-on |
| V4R3 | under the hardware environment only (experimental): D IPL from the install disc, the licensed internal code install, the OS/400 install, and an A IPL of the installed system to the Main Menu |
| V4R1 | the Advanced/36 release, under the hardware environment only (experimental): D IPL from the install disc, the licensed internal code install with SSP as the planned operating system, its IPL from the disk, the SSP install from its disc (the generation and reload) and SSP's IPL from the disk to the System/36 main help menu (`qa/packs/v4r1-install-hardware.pack`).  OS/400 as the planned operating system, and the licensed programs on the SSP disc, are not measured |
| V3R6 | the first PowerPC release, under the hardware environment only (experimental), on a 9402-400 (processor feature 2130, its 9162 IOP and a 2661 workstation controller): D IPL from the install disc, the licensed internal code install, the OS/400 install (an A IPL) to the Main Menu, and an A IPL in normal of the installed system to Sign On (`qa/packs/v3r6-install-400-hardware.pack`) |
| V5R1 | the licensed internal code install and the OS/400 install to the Main Menu; A or B IPL of the installed system to the Main Menu (manual) or Sign On (normal); C IPL (manual and normal) to the interactive device exerciser's sign-on; D IPL from the install disc onto the installed disk to the dedicated service tools ([test matrix](generic-ipl.md#what-is-measured)) |
| V5R2 | from each of its two licensed internal code discs: the licensed internal code install; C IPL (manual and normal) to the interactive device exerciser's sign-on; D IPL onto the installed disk to the dedicated service tools.  The OS/400 install stops at the disk configuration report `15104000` (`B6005090` on the load source), an emulator issue apart from the IPL ([test matrix](generic-ipl.md#what-is-measured)) |

Every release in the table IPLs by the same procedure, with no data of its own in the
repository: the copy is placed from the load source's own LID directory, held to the
description it carries of itself (V3R6's copies carry none: they are held to their load table),
and every site is derived from it
([generic-ipl.md](generic-ipl.md)).  V5R2 needs more than 128 MB of main store
(`init --main-store 512`).

V4R4's install was run on three disk unit models (6606, 6717 and a 6718
behind a 6717 controller); running.md gives the commands
([three IPLs](running.md#a-machine-and-its-install-in-three-ipls)).

No release is selected or recognised.  The sites are derived from whatever copy is placed, so
the role table carries no per-release rows: the same site rules find every site in the A, B and
install-disc copies of V4R4, V4R5 and V5R1, and in the V5R2 install-disc copies.
One more site, the service tools' console choice, is in the code the link loader pages in from
the load source's static segments (`linked_code_segments`), not in a placed object: on an
IPL type C in mode 0 the `simulator_choice` rule finds it on the installed load source in every
function of its name, found by the function's descriptor (the load source may keep a module
twice; every function must hold exactly one site, all asking for the same answer, or the run
stops before the first instruction), and the machine answers it with a declared patch at its
effective address.  On A, B and D nothing is read from those segments and the site is not
armed.

Where a copy is placed from is not release data.  An A or B IPL places the copy of that name,
and a C IPL the B copy (the copy a machine normally runs; the A copy is the spare; the system,
told type C, starts the interactive device exerciser), from the installed load source's own LID
directory: the vector object's LID (the B copy's with the B bit
set), then every object its load table names, from the LID of that object's id with the same
bit, at the real address the table gives; an object the directory keeps no copy of is zeros of
its recorded size, and a copy whose size is not the table's is refused (a longer copy whose
excess is zeros is placed at the table's size).  The load table is where the vector's boot
control block says (`load_table_pointer`).  No segment is declared.
A segment address becomes a disk page through the load source's static directory, whose records
are extents of a segment's address space (start, length, base page), a segment possibly kept
as several; each LID record's first sector must be where the extents put it.  No page of the
disk is declared: each sector's header names the address of the page it keeps, and a
directory's header and table pages are pages naming its addresses.  A disk may also keep a
directory for older code, describing no licensed internal code: the static directory is the
first that places the LID directory, which is read where it places its address.  The function
names of a placed copy are read from the descriptors its traceback records point at, in a
placed object or in the same side's copy of an object the load table does not place.  A copy
the load source does not carry this way stops the machine before it starts, naming the other
copy when that one places.
The placed copy (and on a D IPL the disc's or tape's objects, an A copy) is then held to the
description it carries of itself (`[image.self_description]`): exactly one nucleus block in the
vector object, whose side byte is the side placed, and every placed object's segment named by a
block, in its header's segment list or in one of its entries.  The service blocks' side byte is
reported, not checked: their header is not laid out alike in every release.  The nucleus block's
format word says how the blocks are laid out (`format_word`, `header_formats`): format 2, V4R3's,
keeps the side byte and the segment list elsewhere in the header and maps no storage in its
entries, and a copy whose blocks map none executes each object at its load address's segment
form as well as at its real forms.  A copy that
disagrees is refused before the first instruction, as one that is not one image is.

## The environment set

The licensed internal code reads an environment-mode byte at IPL, and the machine declares it
from `[machine] environment` ([configuration](configuration.md#the-firmware-environment)): 0,
the simulator environment (the default), or 1, the hardware environment (below).  Under the
simulator environment the code leaves some services to its firmware; the machine declares them
as one set (`solstice-environment`) and arms it only in that environment: the service processor's message
path and DMA window (answered at the interface object's methods), the interface object itself,
the service-tools log with no log object, the static-directory microcode gate, the service
tools' console choice (the register an IPL type C's exerciser tests is given the hardware mode's
answer, so it takes the twinax console rather than a simulator console the image leaves
unbound; a declared patch, below), the main-store heap's simulator-mode size check (answered as the hardware mode only for a copy whose object the
check would trap on; a copy that passes it, or on which the check does not derive, is left as
it is, with the reason in the banner), and the reserved primary opcode's
requests (answered by the processor).  The set is printed on one line of the banner, which counts
the behaviours actually armed, and accounted for at the end of the run.  The I/O declarations
(the presence latch and the IOP's VPD entry, delivered at their readers' sites) are the
simulator environment's as well: under the hardware environment none of their readers is armed
or required, and the end of the run counts each armed reader's crossings (`-- DECLARE:`).

The service processor answers a panel-status read (message `0x48`) with the panel's status
word at `+0x04` of its acknowledgement: bit `0x02000000`, the keylock one-hot at bits 16-19 (as
the IPL parameter block encodes it) and `0x8` with the IPL type at bits 8-11, both this IPL's.
V4R4 and V4R5 read it at IPL; V5R1 also reads it when it retrieves the IPL attributes (starting
TCP/IP does), and fails that request when the read is declined.  With no keylock or IPL type
declared the read declines.  The auxiliary byte is written only into a time-of-day read's
acknowledgement.

### The hardware environment

`[machine] environment = "hardware"` (experimental; what `init` declares, where the key's default
is the simulator environment, the control) declares byte 1: the licensed internal code runs as on a
real system unit, and the machine presents what that unit's firmware and service processor
present instead of answering the simulator firmware's requests.  Everything below follows from
that one declaration; none of it is chosen apart.  The trace says it in its `-- ENVIRONMENT:`
lines.

* **The service processor is units 0 and 1 of the bus.**  The system reaches it as a bus unit:
  direct-select probes of the cards (answered by the bus controller with one completion record:
  present or absent, and loaded; a probe of an empty card position completes suppressed and the
  bus follows it with a bus time-out, which the system recovers from and takes as no card), the
  OLC request of the service processor's own IPL, CE
  messages as the data of message doorbells (acknowledged by an inbound message with the
  request's type and a return code, from the same message table the simulator environment's
  interface uses), and DMAs with its storage on the short doorbell, each completed by an SSOPC.
  With the service processor at units 0 and 1, a record a device originates (the I/O
  processor's storage request, the console's +RSP(ACTLU)) names the I/O processor's own unit.
  The front panel's SRC history is fed from the displays it takes.  When the system asks for an
  IPL -- at the end of the licensed internal code install -- or for a power-off, the service
  processor takes the machine as the simulator environment's call does: the IPL ends and the
  next is built, in the same run.
* **The IOP behind the load source is loaded when the system starts (inferred).**  To IPL a real
  system unit the service processor reads the licensed internal code off the load source, through
  the IOP the load source is behind, so that IOP must already be loaded and running: the
  direct-select status of its card (card 1, unit 1) says loaded from the first read, and V4R3,
  V4R4 and V4R5 then leave its install out.  No real machine was observed doing this; the bus
  report declares it as inferred (`DECLARED bus0.unit1.install`).  A UnitReset of the IOP's card
  leaves it not loaded, and the system's installer loads it again: the IOP answers its GLD with
  the first card-firmware LID the load source lists for its type, its ISL with an ack and then
  its OLC; the service processor asks for its PIT and reports its re-IPL done.  The activate's
  BUIP is answered with the IOP's own (the system's parameters, the IOP's type) and the
  adjust-bus-parameters message with the same message.  No release's code is patched for it.
* **What the service processor leaves in main store**: the hardware I/O VPD (one bus control
  adapter, the SPD bus, no expansion cards) where the boot control block points, the NACA given
  the same pointer where the image keeps that slot empty (V4R3 has no NACA: the doubleword
  there is its vector object's code, and stays); the processor's cache description in processor
  area 0 (the values the image's simulator-environment code stores for itself, with the declared
  model's cache lines, below); the processor's cycle time and time-base period in processor area
  0 (+0x430 in 2^-22 time-of-day units, +0x434 in 2^-20 units a time-base tick) from the
  declared `[clock] rate` -- the system times its intervals by that period until it has measured
  the time base itself, so a time base that ran at another rate than the period said would make
  every early wait that much longer or shorter; and the IPL
  parameter block's format-0 IPL source by the IPL type -- source 1 for A, B and C, source 4 for
  D -- with power-on reset and main store not preserved.
* **An image with no hypervisor** (V4R3) leaves the hypervisor area's slots null: its own
  SP-areas mapper fills them, under the simulator environment only.  The role table names that
  function (`area_mapper`) and each slot's offset is read from its code, so the placement check
  reads a null slot as the area plus that offset; under the hardware environment the service
  processor names every null slot (its E=R form) and stages the SP-areas header entries the
  image leaves zero, from a declared table (V4R4's).  The trace's power-on says both (`-- I/O VPD`,
  `-- SP AREAS`).
* **The model's vector object.**  The declared model's own vector object (`[image.hardware]
  vector_objects` in the role table; model `"150"` is `81900703`) is placed at real 0 in place of
  the simulator's; the installed load source keeps it beside the other, and its load table names
  the same objects.  It carries no start-up code: the machine does what that code does (the
  processor counted, SPRG0 its processor area, the machine state register, r13) and enters at
  `0x100` through the real-address window's form, `0x8000_0000_0000_0100`, as that code does.
  Every interrupt enters its vector the same way, at the offset's E=R form (`vector::entry`):
  V4R1's external vector turns relocation on in place and branches relative, which no page-table
  or segment-table entry maps and only that form can fetch.  A model the profile names no vector object for is refused at the IML, naming
  the models it knows.  The model whose vector object is placed is `[machine] hardware_model` where one
  is declared: the system unit the machine presents, which the VPD's model and processor feature
  do not have to name.  The processor and the I/O VPD are the machine's own whatever either
  names, and the machine type is the one its service processor's store holds (`init` writes
  `model`'s: 9406 for an 820 or an 810, else the 150's 9401); the VPD's two fields (and what the system shows of them) follow
  `model` and `feature`, and so do the processor's cache lines.  The IPL's `-- ENVIRONMENT`
  line names the vector object's model, and the VPD's model too where it differs.
* **The cache lines.**  The licensed internal code strides its storage clears by the
  data-cache line the cache description gives, one `dcbz` a line, so the line presented and the
  line `dcbz` zeroes are one value: presenting one and zeroing another leaves bytes uncleared or
  clears a neighbour's.  The cache description carries the instruction-cache block and the
  data-cache line of the processor `[machine] model` names (`solstice_environment::models`, the
  per-model table in code, beside the machine type: 64 and 32 bytes for `"150"`, 128 and 128
  for `"810"` and `"820"`).  A model the table does not name presents its system unit's
  (`hardware_model`'s) lines, so another model's VPD over the 150 presents the 150's 64 and 32;
  a system unit the table does not name either is refused at the IPL.  The rest of the
  description (4 KB caches, no L2, no L3) is the 150's for every model.  `icbi` is a no-op (the
  processor keeps no instruction cache), so the instruction block changes only how many the
  code issues.  The trace's power-on says the lines and whose they are (`-- PROCESSOR VPD`).
  Under the simulator environment the image's own code writes the description and `dcbz`
  zeroes its 32 bytes, whatever the model.
* **The bus controller's registers.**  Its time-of-day register answers the machine's time of
  day, and a store to it sets that time from then on (V4R3 sets it at IPL; the bus report lists
  each set); the service processor's unit answers a time-of-day read with the battery clock as
  it stands at that instant, and takes a write into it, as the simulator environment's interface
  does -- the IPL anchors the system's clock on that read; its system interval timer raises its expiry (source 9) at the deadline set and takes its
  EOI; the processor-capacity component's signal stores are accepted.  Every other store the bus
  does not act on, every request it declines, and an interrupt producer held for 30 s of guest
  time stop the run with their names: this bus is modelled register by register, and the
  end-of-run report lists the stores it took without effect.
* **The clock.**  The hardware's wait-state task spins rather than asking to idle.  The processor
  runs no faster than the declared rate (`[clock] rate`) under the host clock in either
  environment -- its time base, work at the rate plus what idle added, never ahead of the wall, in
  laps of at most 1/200 s -- and under this environment it
  recognises the spin by its properties alone -- an iteration from the low-priority hint back to
  itself that does nothing but poll and store a time stamp, two iterations agreeing -- and the
  machine serves it as an idle request, up to the time base's nearest crossing.  The end-of-run
  clock report counts the recognitions, the services and the pacing's sleeps.
* **The spin's own polls.**  The wait-state loop gates some of its polling on periods of its
  own: it compares the time base with a stamp it keeps plus a period and, when the period has
  passed, restamps the cell and polls.  V4R5's loop keeps two, about 10 µs and about 5 ms
  apart; the slower one's iteration comes with the faster one's stamp overdue too and restamps
  both, compares a task's deadline, and re-arms its own stamp with the nearer of that deadline
  and the time base plus its period, by a select on the compare of the two.  The recogniser
  learns up to two such polls in a recording, each from the iteration that restamps its cell,
  verifies each at the next agreement, and serves past both to the loop's other deadlines --
  the task's among them, from the slower poll's iteration -- still capped by the decrementer
  and the bus.  A select of a time-base value is followed only when a compare whose crossing
  ends the service made the choice.  The module documentation of `idle.rs` states the rules;
  the clock report counts the polls learned, refused and forgotten, the services past one poll
  and past two, and the selects each way.

The environment set's sites are derived from the copy here too, and not armed; a site its rule
does not find in a copy (V4R3 has no partition interface) is said in the trace (`SITE| ... NOT
DERIVED`) and left out, where the simulator environment refuses the copy.

Measured under it: V4R4 and V4R5 from blank disks through the licensed internal code install,
the OS/400 install and a normal A IPL to the Main Menu (the install packs,
[testing.md](testing.md)); an IPL after the system's own power-down reads "Previous system end:
Normal".  V4R3, under the hardware environment only, the same way: its licensed internal code
install from the install disc, the OS/400 install and a normal A IPL to the Main Menu
(`qa/packs/v4r3-install-hardware.pack`).

**How a site knows its own code.**  A real address is a frame at one moment: the system pages,
and the frame an instruction was placed in can later hold another program's code while the
instruction itself, paged back in, sits in another frame.  So every site -- the environment
set's and the I/O declarations' -- is armed only at the effective addresses its instruction
executes under (its object's forms, from the copy's own description of itself, the untranslated
form among them), which follow the code into whatever frame holds it, and never at the real it
was placed at: other code in that frame is not called out at all.  At one of its addresses a
site is answered only for its own code: privileged state, with the placed instruction word in
the frame it was fetched from.  Anything else there is foreign code: it runs on unanswered; the
first time a site sees it is an event in the operator's log (`SITE`) and a line of the trace,
and the end of the run lists every site that saw it.  Names follow the same rule: the
heartbeat, the stop dump and a snapshot's report name code through its effective address --
and code outside every placed object by its 16 MB segment -- never by the frame it is fetched
from.

## Observers

An observer is code that watches a run and cannot change it.  The crate `solstice-observe`
(re-exported as `solstice_system::solstice_observe`) is its whole surface: an `Observer` is told
nothing until it arms, once the image is placed and before the first instruction, and then only
about what it armed --

* **execute** sites: a function by name (`Site::Symbol("name")` or `"name+0x10"`, every
  effective address the placed image may execute it under), an effective address or a real
  address, single words or ranges; each with a budget (`Budget::Every`, or `Calls(n)` per
  instruction) and optionally followed (told when the next instruction leaves the arm);
* a **sample** of every callout the system holds and every service tick;
* a **stream** of every instruction, or of every instruction whose stack pointer is in one 16 MB
  segment, over a window of steps;
* a **data watch**: loads, stores or both in a range, by effective or real address, over a window,
  up to a cap;
* the **external interrupts** delivered; a **deadline** at a step or every so many steps.

What it is handed reads the guest and nothing else: registers, storage by real or effective
address (a translation that writes nothing), the placed image's names, and the processor's
ledgers as plain data.  What it asks -- more arms, a retirement, an event, a line of the trace, a
stop -- is queued and done after it returns.  An observer's sites are its own: the system runs
none of its own work at them, so an armed observer leaves the machine's events, their steps and
the external interrupts' deliveries exactly as they are without it.

A program of your own is the `solstice` command line with an `Extension` -- its name, the boot
flags it adds, and the observers it builds for each boot:

```rust
fn main() -> std::process::ExitCode {
    let code = solstice_system::cli::main(std::env::args().collect(), &mut MyExtension);
    std::process::ExitCode::from(code.clamp(0, 255) as u8)
}
```

Every arm is in the run's banner (`CONFIG| observer: ...`), and at the end of the run the trace
says, for each, what it saw: `-- OBSERVER <name> #<arm> <kind> <label>: N site(s), executed E,
delivered D, silent S` -- every execution of its sites while it was armed, past its budget
included; a name the image does not carry is listed UNRESOLVED; an arm marked as the observer's
control that never fired makes its other silences VOID.

Every boot arms one observer of its own, first: **the stop dump**.  When a run stops anywhere but
its instruction cap -- the guest halts, a trap the machine cannot service, the operator's signal
-- the trace gets every register, the storage registers, the trap, the call stack unwound by its
back chain and named by effective address (a broken chain link recovered from the function's own
`stdu r1,-N(r1)` prologue where it can be), and the code around the PC and around the return
point.  The STOP block names the trace line it starts on (`dump  trace.log:LINE`).

`crates/solstice/examples/armed_noop.rs` is one such program: it arms every kind and does nothing
(`cargo build --release -p solstice --examples`).
