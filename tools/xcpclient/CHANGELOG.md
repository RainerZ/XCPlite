# Changelog xcpclient

All notable changes to xcpclient are documented in this file. Changes to the XCPlite library are in the [XCPlite changelog](../../CHANGELOG.md).

xcpclient is released together with XCPlite. Each entry names the xcpclient version (`version` in `Cargo.toml`) and the XCPlite version it was released with. The xcpclient version was not always increased in the past: some XCPlite releases contain xcpclient changes with an unchanged version number, some versions were released together with several XCPlite versions. The XCPlite versions are noted for each entry.


## [Unreleased] - XCPlite V2.5.0 (unreleased)

- VLSD prototype (variable length objects, see [docs/VLSD.md](../../docs/VLSD.md)): xcpclient uses `xcp_registry` from a local clone of the xcp-registry repository (path dependency `../../../xcp-registry/xcp_registry` in `Cargo.toml`) until the next `xcp_registry` release, because of the A2L reader support for `BLOB` objects.
- `BLOB` objects of an A2L file are measurement variables: `--list-mea` shows them as `blob`, `--mea` measures them with their maximum size, the console output shows no value.
- VLSD DAQ lists: a `BLOB` with a measurement `<name>.length` is measured with a VLSD DAQ list (mode bit 0x80), which transfers only the actual length per event, when the XCP server reports driver version 0x25 or higher. The DAQ decoder reassembles the samples from their DTOs, a sample with a lost DTO is dropped. `--list-mea` marks VLSD objects, the console shows the length and the first 16 bytes in hex. A measurement of VLSD objects with an output without VLSD support (`DaqWriter::supports_vlsd`: MDF, CSV, Perfetto) is an error, it is not started. The values of the MCP tools `xcp_read` and `xcp_sample` leave VLSD objects out. A server which rejects the mode bit (built without `OPTION_DAQ_VLSD`) is reported as error.
- MCAP output of VLSD objects: one channel per object with the topic `/<object name>`, schema encoding `omgidl` (IDL and root type from the `ObjectDescription` annotation of the `BLOB`), message encoding `cdr`, the format of Foxglove for CDR messages. Samples with length 0 are skipped.
- MCP server mode: `xcp_measure_start`, `xcp_status` and `xcp_measure_stop` count the signals and DAQ lists of a recording from the DAQ layout. Before, they were counted by the value store of `xcp_read`, which is stopped at the start of a measurement with VLSD objects, and a recording of VLSD objects reported `0 signals in 0 DAQ lists`.
- An output (`DaqWriter`) whose start fails is an error, the measurement is not started. Before, the output was stopped and the measurement ran without it, the error was only logged: an MCP recording into an MDF file of a VLSD object gave an empty file and no error. An output which fails during the measurement is still stopped, the others go on. The output files created for a measurement which is not started are deleted, files which existed before are kept.
- New option `--max-struct-array <N>` (default 16, 0 = no limit, config file key `max_struct_array`): an array of structs with more elements is no longer unrolled into one variable per element and member (`points_._3.x`), it stays one variable of the struct type, which is not listed and can not be measured or calibrated, a warning names it. Before, the 512 points of `point_cloud_demo` gave 2048 variables. The MCP server mode applies the option to every description it loads or creates. Needs `Registry::set_flatten_array_limit` of the local `xcp_registry` clone.
- `BLOB` objects larger than 65535 bytes: the local `xcp_registry` clone stores the size of a `BLOB` in `McValueType::Blob { idl, size }` (u32) instead of the x dimension (u16), larger ones were skipped. `--list-mea` shows the size of a `BLOB` as `<size> byte blob` instead of `1 byte blob [<size>x1]`. A `BLOB` without VLSD measurement, which does not fit into one DAQ list, is skipped with a warning, like an array.

- Calibration with physical values: `Session::write_parameter` takes the physical value, checks it against the limits of the A2L file (which are physical) and converts it to the raw value with the inverse of the parameter's linear conversion (factor, offset); `Session::read_parameter` returns the physical value and the unit. Before, the value was written raw and the raw value was checked against the physical limits, which was wrong for every parameter with a conversion. A floating point value for an integer parameter is rounded to the nearest integer instead of truncated, and a raw value which does not fit into the type of the parameter is an error instead of being cut off. An enum parameter is written and read by its number. `--cal` and `--list-cal` of the command line and the MCP tools `xcp_write` and `xcp_list_parameters` work with physical values too. The low level setters `XcpClient::set_value_u64/i64/f64` still take raw values, their limit check uses the physical value. An `f32` parameter reads as the shortest decimal of the `f32` (`0.301`, not `0.3009999990463257`), as a measured value does.
- `Session::parameter_info`: description of a calibration parameter (type, dimensions, unit, limits, conversion) from the A2L file, without a connection. `XcpParameterInfo`, `A2lConversion`, `A2lLimits` and `A2lType` are exported.
- Calibration of arrays, curves and maps by element: `Session::write_parameter_elements(name, &[(index, value)])` writes physical values to elements, counted row-major (`y * x_dim + x`). Every element is checked first (index, limits, raw value), nothing is written if one is invalid. More than one element is written in one modify group (XCPlite user commands 1 and 2), so the target applies them together; a target which refuses it gets the elements one after the other, with a warning, until the next connect.
- `Session::write_parameters(&[(name, &[(index, value)])])` writes elements of several parameters in one modify group, every element of every parameter checked first; `write_parameter_elements` is this for one parameter. `Session::check_parameter_elements` checks elements as a write does (index, limits, raw value) without writing, and without a connection: for a client which stages values first and writes them later.
- The errors of a write of a scalar by element no longer name the element: `'g_param16'`, not `'g_param16'[0]`, as `write_parameter` names it.
- `Session::read_value` (`XcpClient::upload_value`) reads objects of any size: one `SHORT_UPLOAD` if the value fits into a response, `SET_MTA` and as many `UPLOAD`s as needed otherwise. Before, objects larger than one response (MAX_CTO - 1 bytes) were refused.
- `A2lType::encode` (raw value to little endian bytes, the inverse of `decode`) and `A2lLimits::contains` (physical limit check with the tolerance of the calibration objects).
- Axes (`AXIS_PTS`) are calibration parameters: `--list-cal`, `--cal`, `Session::parameter_info`, `read_parameter` and `write_parameter_elements` take them as they take a curve; an axis with an event is measurable too (`--list-mea` marks it `axis`). `XcpParameterInfo` has `axis` (the parameter is an `AXIS_PTS`) and `axes` (`[Option<XcpAxis>; 2]`, x and y of a curve or a map): `XcpAxis::Shared(name)` for a `COM_AXIS`, the name of its `AXIS_PTS`, `XcpAxis::Fixed(conversion)` for a `FIX_AXIS`, points 0..n-1. `XcpAxis` is exported. The A2L reader of `xcp_registry` 0.2.0 loads no `AXIS_PTS` and sizes a `CURVE` or `MAP` only by `MATRIX_DIM`, so XCPlite's curves and maps (sized by `AXIS_DESCR`) and their axes need `xcp_registry` 0.2.1; with 0.2.0 xcpclient builds and works as before.
- `--list-cal` and the MCP tool `xcp_list_parameters` show arrays, curves, maps and axes without a value: kind, dimensions, unit and axes (`curve [7] ms, x axis shared kParameters.test_axis_x`, `x axis fixed`). Before, they showed the value of the first element as if it was a scalar. New `Session::describe_parameter`. The dimensions of XCPlite's curves and maps need `xcp_registry` 0.2.1, with 0.2.0 they are scalars: `Cargo.toml` uses the path dependency to the local clone again (see the VLSD entry above) until 0.2.1 is released.

## [4.3.0] - XCPlite V2.4.5 (unreleased)

- Measurement of arrays.
- New MCP server mode (`--mcp`, `--mcp-read-only`, `--mcp-dir`, cargo feature `mcp`, default on): xcpclient offers its functions as tools to an AI assistant and keeps the XCP connection between the tool calls, see `docs/MCP.md`.
- MCP server mode, measurement: `xcp_sample` observes signals for a time window and returns statistics (count, rate, minimum, maximum, mean, last value), `xcp_measure_start` and `xcp_measure_stop` record signals into MDF, MCAP, CSV or Perfetto files in the background, optionally for a given duration. `xcp_read` returns the last sample of a signal of the running measurement, `xcp_status` shows the progress. A recording is stopped and its files are completed on disconnect, on shutdown and when the connection is lost.
- MCP server mode, A2L and parameter files: `xcp_load_a2l` loads or replaces the description of the connected target, `xcp_create_a2l` creates an A2L file from an ELF file (offline or with the event and segment information of the connected target), `xcp_save_parameters` and `xcp_load_parameters` save and load the calibration segments (`.hex`, `.bin`). The warnings and errors logged while a tool runs are part of its result, warnings about single variables of an ELF file are summarized by reason.
- The EPK of an ELF file is compared with the EPK of the target, when an A2L file is created from it while connected (`--elf` with `--create-a2l`, MCP `xcp_connect`, `xcp_load_a2l`, `xcp_create_a2l`). A mismatch is handled like the one of a loaded A2L file: the command line asks or needs `--yes` and ends with exit status 1 otherwise, the MCP tools need `accept_epk_mismatch`. Before, an ELF file of another software version gave an A2L file with wrong addresses without a warning.
- xcpclient no longer panics, errors are reported with an error message and exit status.
- An error is reported once. Before, several errors were logged where they occurred and reported again at the end, often with less detail (`A2L upload failed`). An EPK mismatch is logged as a warning, it is an error only if it is not accepted.
- `--mea` with names or a regular expression which match no signal that can be measured is an error with exit status 1. Before, it was a warning and the exit status was 0.
- Removed: the options `--sxi` and `--baud-rate`. xcpclient has no serial transport, `--sxi` only wrote the serial transport layer into an A2L file created from an ELF file. The keys `sxi` and `baud_rate` in a config file are ignored.
- Command-line help: the text is wrapped to the terminal width (at most 120 columns, clap feature `wrap_help`), the options are grouped (Connection, A2L file, ELF file, Calibration, Measurement, Measurement output files, Test, MCP server). `-h` shows a one-line summary per option, `--help` the details. Before, both showed the same unwrapped text with lines of up to 555 characters.
- Fixed: an A2L upload (`--upload-a2l`, MCP `xcp_connect`) emptied the A2L file of an XCPlite application running in the same directory, when the A2L name contains a dot (`hello_xcp_V2.3`, the EPK is part of the name). The upload then failed with `A2L upload failed`. The check which avoids overwriting this file, and the name `<name>_upload.a2l` used instead, were built with `Path::with_extension`, which takes `.3` as the file extension. The default name of the parameter file (`--upload-bin`, `--download-bin` without `--bin`) had the same problem with an ECU name with a dot.
- Fixed: loading an A2L file failed with `Failed to load included file XCP_104.aml`, when `XCP_104.aml` was neither next to the A2L file nor in the working directory (`--upload-a2l`, `--a2l`, `--fix-a2l`, `--test`). xcpclient now writes `XCP_104.aml` next to an A2L file which it uploads, loads or creates without `--embed-aml`, if it is not there. An existing file is not replaced. Before, only the MCP server mode did this.
- A measurement whose stop command fails (connection lost) completes its output files. Before, an MDF file could stay unfinalized when the receive task had terminated.
- Uploaded A2L and ELF files are written to a temporary file `<file>.part`, which gets its name when the upload is complete. An existing file is not touched before, a failed upload leaves no empty file.
- MCP server mode: the files the server writes on its own (uploaded A2L file, `XCP_104.aml`, an A2L file created from an ELF file without a given name) go to the cache directory of the user (`~/Library/Caches/xcpclient`, `~/.cache/xcpclient`), not to the working directory. `--mcp-dir` sets another directory, it no longer changes the working directory.
- New cargo feature `cli` (default on) for the command line tool and the crates only it needs (clap, figment, env_logger). xcpclient without the MCP mode is built with `cargo build --no-default-features --features cli`, before `--no-default-features` was enough. The unused dependencies anyhow and lazy_static are removed.
- The steps of xcpclient (connect, A2L upload/create/load, parameter read/write, parameter files, measurement) are methods of a `Session` in the library instead of one function in `main.rs`. The writers and `a2l_fix` are modules of the library.


## [4.2.0] - XCPlite V2.4.3 (2026-11-26)

Version 4.1.0 existed only on the development branch and was not released.

- New option `--perfetto <file>`: writes spans, span links and signals as a trace file for Perfetto (Chrome Trace Event JSON format), see `README.md`. The span and link signals needed for the trace are automatically added to the measurement (option `--trace-auto`).
- Print values in physical unit or as enum strings in console and csv. Enum conversion is used to display span names.
- The CSV file has a new column `unit`.
- New option `--mdf <file>`: writes an MDF4 file.
- New option `--mcap <file>`: writes an MCAP file.
- `--upload-bin` writes the new context list and events with their context id, if there are any.
- The BIN reader shows the context list and the memory segment numbers.
- Improved timestamp wraparound detection for very sporadic events.
- The console output of `--mea` shows events by name, `EVENT: <event> (id=<id>, daq=<daq>), ...`.
- Measurement (`--mea`) is no longer limited to 123 signals or one packet per event.
- Measurement setup merges signals of an event which are adjacent in memory.
- Measurement reports a signal which is too large for the XCP server and more than 1024 DAQ lists as an error. These cases panicked before.
- Fixed reporting of lost DAQ packets.
- The UDP socket requests an 8 MB receive buffer to reduce UDP packet loss on high data rate.
- Fixed A2L and ELF upload of files smaller than the maximum command size, they were reported as not available. `GET_ID` size 0 is reported as file not available without sending `UPLOAD`.


## [4.0.1] - XCPlite V2.3.5 (2026-11-21)

The version was not increased for this release.

- The registry crate `xcp_registry` is used from crates.io (version 0.1) instead of as a git dependency on xcp-lite. It has moved to its own repository, <https://github.com/RainerZ/xcp-registry>


## [4.0.1] - XCPlite V2.3.2 (2026-10-14)

- The DWARF location expression parser no longer floods the log with warnings about variables which are dropped anyway by the filters, or which are markers the XCPlite macros generate in the code of the application (`evt__`, `trg__`, `cap__`, `xcp_meta__`, `evt_id_<event>`, ...).
- A local variable without any `DW_AT_location` in the debug information is now reported with a warning instead of silently missing from the A2L file.
- The messages of the location expression parser now name the compilation unit and the declaration line of the variable (`main_c:178: 'delay': ...`), the variable name alone does not identify which of several variables with that name is meant.
- A variable which the compiler spread over several locations (`DW_OP_piece`) is now reported as split into slices. A single piece covering only a part of the variable was silently registered with the address of the slice before, it is now rejected like the multi piece case.
- Static variables in functions now always get the function prefix in the A2L name (`main.counter`), before only when the name was used more than once. A metadata marker in the function did not reach a static variable with a unique name. The default page of a calibration segment declared in a function keeps the segment name. Renames objects in existing A2L files, e.g. `evt_id_<event>` of an event created in a function.
- The segment index variables `calseg_id_<segment>` and `calblk_id_<block>` of the calibration segment declaration macros are no longer registered as measurements.
- `--fix-a2l` now rewrites the A2L file with the event ids and calibration segment numbers of the target, the original is kept as `<file>.a2l.bak`. The event ids in the addresses of dynamic addressing mode (stack variables) and the segment numbers in calibration segment relative addresses are corrected as well, it panicked on those before. Only A2L files created by xcpclient are accepted.
- Bugfix: without the `xcp_cals` section, the `epk` calibration segment was not always numbered 0 in the A2L file, the segments were numbered in the order of the debug information, where the application usually comes before the library.
- Without the `xcp_cals` section (no `OPTION_SECTION_REGISTRATION`), a calibration segment declared with `CalSegDecl`, `CalBlkDecl` or `CalSegDeclRef` is reported, the target never creates it. More than one calibration segment is reported as well, their numbers are in declaration order, the target numbers them in creation order.
- Without the `xcp_epk` section (no `OPTION_SECTION_REGISTRATION`), the EPK string is read from the variable `xcp_epk__` of `XcpCreateEpk`, using its DWARF location and the initialized data of the ELF file. A missing `XcpCreateEpk` call, or an EPK string which the compiler or linker removed, is reported with a warning and a hint what to do.
- `ADDR_EPK` is now the address the target maps to its EPK (`XCP_ADDR_EPK`, `0xFFFFFF00` with absolute, `0x80000000` with segment relative addressing of calibration segments), not the address of the `XcpCreateEpk` string. The target keeps its own copy of the EPK given to `XcpInit`, the EPK check of a tool now reads the EPK the target actually uses.
- The EPK in the A2L file is truncated to 31 characters and space, tab and colon are replaced with an underscore, as `XcpInit` does on the target. A changed EPK is reported with a warning.
- The `epk` calibration segment has the size of the target segment (32 bytes) in an offline A2L file, not the length of the EPK string. In online mode, the different address of the `epk` segment of the target is no longer reported as a mismatch.
- Bugfix: in online mode with absolute addressing, a calibration segment which the target reported was not used to find the calibration variables in it.
- Bugfix: `--list-cal` and `--cal` with `--elf` panicked on a calibration segment struct. The registry created from the ELF file is now flattened like a loaded A2L file, the A2L file keeps the typedef structure.
- `--test` collects GET_DAQ_CLOCK latency statistics
- New option `--embed-aml`


## [4.0.0] - XCPlite V2.2.1, V2.2.2 (2026-09-14)

Breaking change: the frame address convention of the XCPlite trigger macros changed, A2L files for stack variables created by xcpclient 4.x need XCPlite V2.2.1 or later and vice versa.

- New option `--default-event <id>`: event used for the DAQ measurement of variables without a fixed event, such as global variables.
- Captured local variables of the event triggers are registered from the capture structs (`cap__<event>`).
- New command line option elf-unit-limit-min, to reduce large logs and unwanted A2L entries.
- Improved warnings for clangs non frame based based locals.
- The addressing mode signature of the target (`XCPLITE__<signature>`) is read from the ELF symbol table instead of the DWARF variables, so it is found when the debug information of the XCPlite library is not parsed or present.
- The compilers which built the ELF file are logged.
- Metadata markers (`XCP_COMMENT`, `XCP_UNIT`, `XCP_LIMITS`, `XCP_READ_WRITE`) of local variables in C compilation units built with GCC are applied again.
- A metadata marker at file scope is no longer applied to the local variables of the same name in functions.
- Functions with an event trigger which the compiler inlined are detected (abstract instance, inlined copies and the out of line copy) and stack frame relative variables are not registered.
- DWARF 5 location lists referenced by index (`DW_FORM_loclistx`, clang) are evaluated like the location lists of DWARF 4.
- A location list is accepted only if all its entries describe the same memory location, which replaces the previous unsafe heuristic approach.
- The relative addresses of local variables are now the offsets from the DWARF frame base without correction, the call frame information parser is removed. The trigger macros pass a matching base to the target: `xcp_get_frame_addr()` in `xcplib.h` is `__builtin_dwarf_cfa()` under GCC (CFA on every architecture) and `__builtin_frame_address(0)` under clang (frame pointer register).


## [3.0.10] - XCPlite V2.1.12, V2.1.14 (2026-09-06)

- Improved variable registration for global and static variables.
- Global variables and local static variables in functions without event trigger are registered, but not associated to any specific default DAQ event.
- Unique typedef names for struct/class types with the same name in different namespaces, classes or functions (`motor_control.Input`, `valve_control.Input`). Previously all variables of such types referenced the first registered typedef and were shown with the wrong type.
- Global variables with the same name in different namespaces are registered with namespace qualified names (`motor_control.input`, `valve_control.input`) instead of dropping all but the first one.
- A struct type which is used for measurement and for calibration variables gets separate typedefs.
- The GCC declaration and definition entries of a namespace scope variable are merged, they no longer produce duplicate instance errors.
- Variables with internal linkage in a namespace and without DWARF location (e.g. metadata markers `XCP_COMMENT(motor_control__input, ...)` inside a namespace) are resolved by their mangled symbol name.
- Metadata annotations placed in the same namespace or function as the variable no longer need a scope prefix (`XCP_COMMENT(input, ...)` in namespace `motor_control` annotates `motor_control.input`), explicit prefixes keep working. Metadata for the typedef fields of namespace qualified instances.
- Local variables without a DWARF location (optimized away) are no longer resolved to the address of a global variable with the same name, only symbols with local binding are considered for them.
- Documentation: new `docs/OFFLINE_A2L.md` for the offline A2L generation with xcpclient (workflow, naming rules, supported types, diagnostics), README updated.


## [3.0.9] - XCPlite V2.1.9, V2.1.11 (2026-09-03)

V2.1.9 was not released on its own, its changes were released with V2.1.11.

Changes of XCPlite V2.1.9:

- Support for the new `XCP_READ_WRITE` metadata macro.
- Added enum conversion support in ELF->A2L converter.
- Updated `mc_registry`, `gimli` and `object` crate dependencies to latest versions.
- New options `--elf_skip_no_metadata` and `--config <xcpclient.toml>`.
- Various bugfixes in debuginfo parsing and `no_a2l_demo` event handling.

Changes of XCPlite V2.1.11:

- EPK validation — A2L file EPK is now compared against the EPK reported by the target; mismatch prints a warning and aborts unless overridden with `--yes`.
- Dependency on `mc_registry` switched to public `RainerZ/xcp-lite` 3.0.9.
- Improved error message when AML file is not found.
- Uses ELF section boundary variables as fallback event detection when `xcp_evts` section is absent.
- Fixed ESP32 image containing multiple DROM segments.
- Handle C++ class types and fix empty typedefs for template structs in offline A2L generation.
- The DWARF type reader was merged up to a2ltool 3.4.1.
- Unique names for field typedefs in the A2L writer (`xcp_registry` update).
- Fixed the size of pointer members in structs and classes.
- No panic on ELF files without `xcp_evts` section or with duplicate event markers.
- README section on supported types and limitations, unit tests with a C++ type fixture.
- Fixed free_rtos_esp32_demo linker map section based event detection when dynamic event management is disabled.


## [3.0.1] - XCPlite V2.1.6 (2026-07-08)

- Refactoring and bugfixes.
- `xcp_registry` dependency switched back to the `xcplite` crate main on VectorGrp.
- Support for the `XCP_LIMITS`, `XCP_COMMENT` and `XCP_UNIT` metadata in the `xcp_meta` section for A2L generation from ELF files.
- Link-time, deterministic event ids from the `tXcpEventDescriptor` constants in the section `xcp_evts`.


## [2.1.3] - XCPlite V2.1.3, V2.1.5 (2026-06-18)

The version was increased to 2.1.3 with XCPlite V2.1.5, XCPlite V2.1.3 was released with version 2.1.0.

- xcpclient only uses the registry (xcp-lite `xcp_registry` crate), not the full Rust xcp-lite stack.


## [2.1.0] - XCPlite V2.1.0 (2026-06-05)

- Improved support for offline A2L creation from ELF files.
- The A2L generator can create an A2L file template with XCP events and segments from the ELF file only, by inspecting the event and segment descriptor memory sections.
- Upload of the ELF file instead of the A2L file (optional custom `GET_ID` of the target).


## [2.0.0] - XCPlite V2.0.1 to V2.0.4 (2026-04-09)

- New xcpclient tool in Rust, for testing and for offline A2L generation.
