// rerun_live
// Live visualization of an XCP measurement in the Rerun viewer (https://rerun.io)
//
// A DaqWriter which sends the physical values of the measured signals to the Rerun viewer while the measurement runs.
// Each signal is an entity <event>/<signal>, its time is the DAQ timestamp relative to the measurement start (timeline daq_time).
// An array is one entity with one series per element. The values are collected and sent as columns every 100 ms (--interval),
// so events with a cycle time of 1 ms or less are no problem. Enum values are shown as numbers.
// Each send is one chunk per signal, select the signals of interest with --mea when there are hundreds.
//
// The Rerun viewer must have the same version as the rerun crate (0.43.2), one of:
//   pip install rerun-sdk==0.43.2
//   cargo install rerun-cli --version 0.43.2 --locked
//
// cargo run --release -- [<ip>[:<port>]] [--tcp] [--mea <regex>] [--time <s>] [--save <file.rrd>] [--interval <ms>]
// Default is 127.0.0.1:5555 with UDP, all signals, until Ctrl+C. The viewer is started, or a running viewer is used.
// With --save, the data is written to a .rrd file instead, open it later with: rerun <file.rrd>
// Fits all XCPlite examples which support the A2L upload (hello_xcp, c_demo, struct_demo, multi_thread_demo, ...).

use std::collections::HashMap;
use std::io;
use std::time::{Duration, Instant};

use rerun::{EntityPath, EntityPathPart, RecordingStream, RecordingStreamBuilder, Scalars, SeriesLines, TimeColumn};
use xcpclient::daq_writer::{DaqLayout, DaqSample};
use xcpclient::{A2lValue, DaqWriter, MeasurementOptions, Session, TransportProtocol, parse_dest_addr};

// Default interval in which the collected values are sent to the viewer
// Each send is one chunk per signal, about 0.7 KB of metadata each, independent of the number of samples in it
const SEND_INTERVAL_MS: u64 = 100;

//--------------------------------------------------------------------------------------------------------------------------------------------------
// RerunWriter

// The values of one signal (one entry of a DAQ list) since the last send
struct Series {
    path: EntityPath,
    elements: usize,  // Number of values per sample, 1 for a scalar
    times: Vec<i64>,  // ns since the measurement start
    values: Vec<f64>, // elements values per sample
}

struct RerunWriter {
    rec: RecordingStream,
    start_ns: u64,
    // The series of each DAQ list, created with the first sample of the DAQ list, None for an entry without numeric values (blob)
    series: HashMap<u16, Vec<Option<Series>>>,
    send_interval: Duration,
    last_send: Instant,
}

impl RerunWriter {
    fn new(rec: RecordingStream, send_interval: Duration) -> RerunWriter {
        RerunWriter {
            rec,
            start_ns: 0,
            series: HashMap::new(),
            send_interval,
            last_send: Instant::now(),
        }
    }

    // Create the series of a DAQ list and log the names of the series (with unit) once
    fn create_series(&self, sample: &DaqSample) -> Vec<Option<Series>> {
        let event = sample.daq_list.event_name.clone().unwrap_or_else(|| format!("daq{}", sample.daq));
        sample
            .daq_list
            .entries
            .iter()
            .map(|entry| {
                entry.decode_array(sample.data)?; // Not decodable, a blob
                let path = EntityPath::new(vec![EntityPathPart::new(event.as_str()), EntityPathPart::new(entry.name.as_str())]);
                let elements = entry.element_count();
                let unit = entry.conversion.unit();
                let suffix = if entry.conversion.is_enum() {
                    " (enum)".to_string()
                } else if unit.is_empty() {
                    String::new()
                } else {
                    format!(" [{unit}]")
                };
                // Array element names in C order: [y][x] for a matrix, the elements are stored x fastest
                let names: Vec<String> = (0..elements)
                    .map(|i| match (entry.is_array(), entry.dim) {
                        (false, _) => format!("{}{suffix}", entry.name),
                        (true, [x, y]) if y > 1 => format!("{}[{}][{}]{suffix}", entry.name, i / x as usize, i % x as usize),
                        (true, _) => format!("{}[{i}]{suffix}", entry.name),
                    })
                    .collect();
                if let Err(e) = self.rec.log_static(path.clone(), &SeriesLines::new().with_names(names)) {
                    log::warn!("Series names of {}: {e}", entry.name);
                }
                Some(Series {
                    path,
                    elements,
                    times: Vec::new(),
                    values: Vec::new(),
                })
            })
            .collect()
    }

    // Send the collected values of all series as columns, one chunk per series
    fn send(&mut self) -> io::Result<()> {
        for series in self.series.values_mut().flatten().flatten() {
            if series.times.is_empty() {
                continue;
            }
            let rows = series.times.len();
            let times = TimeColumn::new_duration_nanos("daq_time", series.times.drain(..));
            let columns = Scalars::new(series.values.drain(..))
                .columns(std::iter::repeat_n(series.elements, rows))
                .map_err(io::Error::other)?;
            self.rec.send_columns(series.path.clone(), [times], columns).map_err(io::Error::other)?;
        }
        self.last_send = Instant::now();
        Ok(())
    }
}

// The numeric value of a physical value, an enum label is mapped back to its value
fn numeric(value: &A2lValue, labels: Option<&[(i64, String)]>) -> f64 {
    match value {
        A2lValue::Label(label) => labels
            .and_then(|labels| labels.iter().find(|(_, l)| l == label))
            .map_or(f64::NAN, |(v, _)| *v as f64),
        value => value.as_f64().unwrap_or(f64::NAN),
    }
}

impl DaqWriter for RerunWriter {
    fn name(&self) -> &'static str {
        "rerun"
    }

    fn start(&mut self, _layout: &DaqLayout, start_ns: u64) -> io::Result<()> {
        self.start_ns = start_ns;
        Ok(())
    }

    // Called for every sample in the receive task of the library: decode and collect, send every send_interval
    fn write(&mut self, sample: &DaqSample) -> io::Result<()> {
        if !self.series.contains_key(&sample.daq) {
            let series = self.create_series(sample);
            self.series.insert(sample.daq, series);
        }
        let time = sample.time_ns.saturating_sub(self.start_ns) as i64;
        let entries = &sample.daq_list.entries;
        for (entry, series) in entries.iter().zip(self.series.get_mut(&sample.daq).into_iter().flatten()) {
            let (Some(series), Some(values)) = (series, entry.decode_array(sample.data)) else {
                continue;
            };
            let labels = entry.conversion.enum_labels();
            series.times.push(time);
            series.values.extend(values.iter().map(|v| numeric(v, labels)));
        }
        if self.last_send.elapsed() >= self.send_interval {
            self.send()?;
        }
        Ok(())
    }

    fn stop(&mut self, _stop_ns: u64) -> io::Result<()> {
        self.send()
    }
}

//--------------------------------------------------------------------------------------------------------------------------------------------------
// Command line

struct Args {
    dest_addr: String,
    protocol: TransportProtocol,
    mea: String,
    time: Option<f64>,
    save: Option<String>,
    interval_ms: u64,
}

const USAGE: &str = "Usage: rerun_live [<ip>[:<port>]] [--tcp] [--mea <regex>] [--time <s>] [--save <file.rrd>] [--interval <ms>]";

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        dest_addr: "127.0.0.1".to_string(),
        protocol: TransportProtocol::Udp,
        mea: ".*".to_string(),
        time: None,
        save: None,
        interval_ms: SEND_INTERVAL_MS,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--tcp" => args.protocol = TransportProtocol::Tcp,
            "--mea" => args.mea = value()?,
            "--time" => args.time = Some(value()?.parse().map_err(|_| "--time needs a number of seconds")?),
            "--save" => args.save = Some(value()?),
            "--interval" => args.interval_ms = value()?.parse().map_err(|_| "--interval needs a number of ms")?,
            "-h" | "--help" => return Err(USAGE.to_string()),
            _ if arg.starts_with("--") => return Err(format!("Unknown option {arg}")),
            _ => args.dest_addr = arg,
        }
    }
    Ok(args)
}

//--------------------------------------------------------------------------------------------------------------------------------------------------

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    env_logger::Builder::new().filter_level(log::LevelFilter::Warn).init();
    let args = parse_args()?;

    // Start the viewer (or use a running one) or write a file
    let builder = RecordingStreamBuilder::new("xcpclient_rerun_live");
    let rec = match &args.save {
        Some(file) => builder.save(file)?,
        None => builder.spawn()?,
    };

    let dest_addr = parse_dest_addr(&args.dest_addr, 5555)?;
    let mut session = Session::new(args.protocol, dest_addr);
    session.connect().await?;

    // Disconnect in any case
    let result = run(&mut session, &rec, &args).await;
    session.disconnect().await?;
    rec.flush_blocking()?;
    result
}

async fn run(session: &mut Session, rec: &RecordingStream, args: &Args) -> Result<(), Box<dyn std::error::Error>> {
    session.upload_a2l().await?;
    let signals = session.find_measurements(&args.mea);
    if signals.is_empty() {
        return Err(format!("No signal matches {}", args.mea).into());
    }
    println!("Measuring {} signals", signals.len());

    let writer = RerunWriter::new(rec.clone(), Duration::from_millis(args.interval_ms));
    session.start_measurement_with(signals, &MeasurementOptions::default(), vec![Box::new(writer)]).await?;
    match args.time {
        Some(secs) => tokio::time::sleep(Duration::from_secs_f64(secs)).await,
        None => {
            println!("Ctrl+C to stop");
            tokio::signal::ctrl_c().await?;
        }
    }
    let summary = session.stop_measurement().await?;
    if let Some(summary) = summary {
        println!("{} packets lost", summary.lost_count);
    }
    Ok(())
}
