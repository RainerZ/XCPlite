//--------------------------------------------------------------------------------------------------------------------------------------------------
// cal.rs — Calibration object management, value read/write, segment load/save

#![allow(dead_code)]

#[allow(unused_imports)]
use log::{debug, error, info, trace, warn};

use std::error::Error;

use crate::bin_reader::bin_format::{CALSEG_NUMBER_UNDEFINED, CalSegDescriptor, ContextDescriptor, EventDescriptor};
use crate::bin_reader::{write_bin_file, write_hex_file};

use super::*;

/// An axis of a curve or a map
#[derive(Debug, Clone, PartialEq)]
pub enum XcpAxis {
    /// A shared axis (COM_AXIS): its points are the values of the calibration parameter (AXIS_PTS) of this name
    Shared(String),
    /// A fixed axis (FIX_AXIS): the points 0..n-1 through the conversion of this name, NO_COMPU_METHOD for the points themselves
    Fixed(String),
}

/// Description of a calibration parameter
#[derive(Debug, Clone)]
pub struct XcpParameterInfo {
    /// Name in the A2L file
    pub name: String,
    /// Address
    pub a2l_addr: A2lAddr,
    /// Type of one element
    pub a2l_type: A2lType,
    /// Array dimensions x, y (MATRIX_DIM, or the number of points of the axes of a curve or a map, or of an axis), [1, 1] for a
    /// scalar
    pub dim: [u16; 2],
    /// The parameter is an axis (AXIS_PTS), the points of a shared axis of curves and maps
    pub axis: bool,
    /// The x and the y axis of a curve or a map, None for a dimension without an axis
    pub axes: [Option<XcpAxis>; 2],
    /// Unit, empty if there is none
    pub unit: String,
    /// Limits from the A2L file, physical values, None for a value which is not a basic type
    pub limits: Option<A2lLimits>,
    /// Conversion of a raw value to the physical value
    pub conversion: A2lConversion,
}

/// An unknown command error of the calibration page commands becomes an explanation, other errors stay as they are
fn cal_pages_unsupported(e: Box<dyn Error>) -> Box<dyn Error> {
    match e.downcast_ref::<XcpError>() {
        Some(x) if x.get_error_code() == CRC_CMD_UNKNOWN => {
            "The target does not support calibration pages (GET_CAL_PAGE, COPY_CAL_PAGE), its calibration segments can not be reset to their default values".into()
        }
        _ => e,
    }
}

/// The calibration object (CHARACTERISTIC or AXIS_PTS) of this name in the registry
fn calibration_instance<'a>(registry: &'a xcp_registry::Registry, name: &str) -> Option<&'a xcp_registry::McInstance> {
    registry
        .instance_list
        .get_instance(name, xcp_registry::McObjectType::Unspecified, None)
        .filter(|instance| is_calibration_type(instance))
}

/// The axis described by a reference to an AXIS_PTS or the conversion of a fixed axis
fn axis(axis_ref: Option<xcp_registry::McIdentifier>, axis_conv: Option<xcp_registry::McIdentifier>) -> Option<XcpAxis> {
    match (axis_ref, axis_conv) {
        (Some(axis_ref), _) => Some(XcpAxis::Shared(axis_ref.to_string())),
        (None, Some(axis_conv)) => Some(XcpAxis::Fixed(axis_conv.to_string())),
        (None, None) => None,
    }
}

impl XcpClient {
    //------------------------------------------------------------------------
    // XcpCalibrationObject, XcpCalibrationObjectHandle (index pointer to XcpCalibrationObject),
    // XcpXcpCalibrationObjectHandle is assumed immutable and the actual value is cached

    /// The calibration object of a handle
    pub fn get_calibration_object(&self, handle: XcpCalibrationObjectHandle) -> &XcpClientCalibrationObject {
        &self.calibration_object_list[handle.0]
    }

    /// Description of a calibration parameter (CHARACTERISTIC or AXIS_PTS) from the registry, without its value, None if there is
    /// none
    pub fn parameter_info(&self, name: &str) -> Option<XcpParameterInfo> {
        let registry = self.registry.as_ref()?;
        let instance = calibration_instance(registry, name)?;
        let (ext, addr) = instance.get_address().get_a2l_addr(registry);
        let conversion = A2lConversion::from(instance);
        let limits = match (instance.get_min(), instance.get_max()) {
            (Some(lower), Some(upper)) if !is_struct_array(instance) => Some(A2lLimits { lower, upper }),
            _ => None,
        };
        Some(XcpParameterInfo {
            name: instance.get_name().to_string(),
            a2l_addr: A2lAddr { ext, addr, event: None },
            a2l_type: A2lType {
                size: instance.value_size(),
                encoding: instance.value_type().into(),
            },
            dim: [instance.x_dim(), instance.y_dim()],
            axis: instance.is_axis(),
            axes: [axis(instance.x_axis_ref(), instance.x_axis_conv()), axis(instance.y_axis_ref(), instance.y_axis_conv())],
            unit: conversion.unit().to_string(),
            limits,
            conversion,
        })
    }

    /// Layout of a calibration parameter with more than one element for --list-cal: kind, dimensions, unit and axes,
    /// "curve [8] ms, x axis shared params.curve_axis", None for a scalar or an unknown name
    pub fn describe_parameter(&self, name: &str) -> Option<String> {
        let info = self.parameter_info(name)?;
        if info.dim[0] <= 1 && info.dim[1] <= 1 {
            return None;
        }
        let kind = if info.axis {
            "axis"
        } else if info.axes[1].is_some() {
            "map"
        } else if info.axes[0].is_some() {
            "curve"
        } else {
            "array"
        };
        let mut s = if info.dim[1] > 1 {
            format!("{} [{}x{}]", kind, info.dim[0], info.dim[1])
        } else {
            format!("{} [{}]", kind, info.dim[0])
        };
        if !info.unit.is_empty() {
            s.push_str(&format!(" {}", info.unit));
        }
        for (axis, letter) in info.axes.iter().zip(["x", "y"]) {
            match axis {
                Some(XcpAxis::Shared(name)) => s.push_str(&format!(", {} axis shared {}", letter, name)),
                Some(XcpAxis::Fixed(conversion)) if conversion == "NO_COMPU_METHOD" => s.push_str(&format!(", {} axis fixed", letter)),
                Some(XcpAxis::Fixed(conversion)) => s.push_str(&format!(", {} axis fixed {}", letter, conversion)),
                None => {}
            }
        }
        Some(s)
    }

    /// Create a calibration object by name from the registry and upload its current value from the XCP server
    /// name may be a regular expression matching exactly one characteristic
    pub async fn create_calibration_object(&mut self, name: &str) -> Result<XcpCalibrationObjectHandle, Box<dyn Error>> {
        let registry = self.registry()?;
        match calibration_instance(registry, name) {
            None => Err(Box::new(XcpError::new(ERROR_NOT_FOUND, 0)) as Box<dyn Error>),
            Some(instance) if is_struct_array(instance) => Err(format!(
                "Characteristic {} is an array of structs which is not unrolled (--max-struct-array), it can not be calibrated",
                name
            )
            .into()),
            Some(instance) => {
                let (ext, addr) = instance.get_address().get_a2l_addr(registry);
                let a2l_addr: A2lAddr = A2lAddr { ext, addr, event: None };
                let a2l_type: A2lType = A2lType {
                    size: instance.value_size(),
                    encoding: instance.value_type().into(),
                };
                // Instances of a typedef (struct) have no limits, xcp_client supports only basic type instances
                let (Some(lower), Some(upper)) = (instance.get_min(), instance.get_max()) else {
                    return Err(format!("Characteristic {} is not a basic type value", name).into());
                };
                let a2l_limits: A2lLimits = A2lLimits { lower, upper };
                let conversion = A2lConversion::from(instance);
                let mut o = XcpClientCalibrationObject::new(instance.get_name(), a2l_addr, a2l_type, a2l_limits, conversion);
                let size = o.get_type.size;
                if size >= 256 {
                    return Err(format!("Characteristic {} has {} bytes, values of more than 255 bytes are not supported", name, size).into());
                }
                if self.is_connected() {
                    let resp = self.short_upload(o.a2l_addr.addr, o.a2l_addr.ext, size as u8).await?;
                    o.value = resp[1..=o.get_type.size].to_vec();
                    trace!("upload {}: addr = {:?} type = {:?} limit={:?} value={:?}\n", name, a2l_addr, a2l_type, a2l_limits, o.value);
                }
                // The object of a characteristic which was created before is replaced, the list does not grow with every access
                if let Some(index) = self.calibration_object_list.iter().position(|c| c.get_name() == o.get_name()) {
                    self.calibration_object_list[index] = o;
                    return Ok(XcpCalibrationObjectHandle(index));
                }
                self.calibration_object_list.push(o);
                Ok(XcpCalibrationObjectHandle(self.calibration_object_list.len() - 1))
            }
        }
    }

    /// Write a raw unsigned integer value, its physical value is checked against the limits from the A2L file
    pub async fn set_value_u64(&mut self, handle: XcpCalibrationObjectHandle, value: u64) -> Result<(), Box<dyn Error>> {
        let obj = &self.calibration_object_list[handle.0];
        if !obj.is_within_limits(A2lValue::Unsigned(value)) {
            return Err(Box::new(XcpError::new(ERROR_LIMIT, 0)) as Box<dyn Error>);
        }
        let size: usize = obj.get_type.size;
        // The value must fit into the type, the bytes above its size would be cut off
        if obj.get_type.size < 8 && A2lConversion::default().to_raw(value as f64, obj.get_type).is_err() {
            return Err(Box::new(XcpError::new(ERROR_LIMIT, 0)) as Box<dyn Error>);
        }
        let slice = &value.to_le_bytes()[0..size];
        self.short_download(obj.a2l_addr.addr, obj.a2l_addr.ext, slice).await?;
        self.calibration_object_list[handle.0].set_value(slice);
        Ok(())
    }
    /// Write a raw signed integer value, its physical value is checked against the limits from the A2L file
    pub async fn set_value_i64(&mut self, handle: XcpCalibrationObjectHandle, value: i64) -> Result<(), Box<dyn Error>> {
        let obj = &self.calibration_object_list[handle.0];
        if !obj.is_within_limits(A2lValue::Signed(value)) {
            return Err(Box::new(XcpError::new(ERROR_LIMIT, 0)) as Box<dyn Error>);
        }
        let size: usize = obj.get_type.size;
        // The value must fit into the type, the bytes above its size would be cut off
        if obj.get_type.size < 8 && A2lConversion::default().to_raw(value as f64, obj.get_type).is_err() {
            return Err(Box::new(XcpError::new(ERROR_LIMIT, 0)) as Box<dyn Error>);
        }
        let slice = &value.to_le_bytes()[0..size];
        self.short_download(obj.a2l_addr.addr, obj.a2l_addr.ext, slice).await?;
        self.calibration_object_list[handle.0].set_value(slice);
        Ok(())
    }
    /// Write a raw floating point value, its physical value is checked against the limits from the A2L file
    /// A value for an integer type is truncated
    pub async fn set_value_f64(&mut self, handle: XcpCalibrationObjectHandle, value: f64) -> Result<(), Box<dyn Error>> {
        let obj = &self.calibration_object_list[handle.0];
        if !obj.is_within_limits(A2lValue::Float(value)) {
            return Err(Box::new(XcpError::new(ERROR_LIMIT, 0)) as Box<dyn Error>);
        }
        let value_size: usize = obj.get_type.size;
        let value_type: A2lType = obj.get_type;
        let value: u64 = match value_type {
            A2lType {
                size: 4,
                encoding: A2lTypeEncoding::Float,
            } => {
                let v = value as f32;
                v.to_bits() as u64
            }
            A2lType {
                size: 8,
                encoding: A2lTypeEncoding::Float,
            } => value.to_bits(),
            A2lType {
                size: _,
                encoding: A2lTypeEncoding::Signed,
            } => {
                let v = value as i64;
                v as u64
            }
            A2lType {
                size: _,
                encoding: A2lTypeEncoding::Unsigned,
            } => {
                let v = value as u64;
                v
            }
            _ => {
                return Err(format!("Values of type {:?} can not be written", value_type).into());
            }
        };
        let slice = &value.to_le_bytes()[0..value_size];
        self.short_download(obj.a2l_addr.addr, obj.a2l_addr.ext, slice).await?;
        self.calibration_object_list[handle.0].set_value(slice);
        Ok(())
    }

    /// Read the value from the XCP server and return it as an unsigned integer
    pub async fn read_value_u64(&mut self, index: XcpCalibrationObjectHandle) -> Result<u64, Box<dyn Error>> {
        let obj = &self.calibration_object_list[index.0];
        let a2l_addr = obj.a2l_addr;
        let get_type = obj.get_type;
        let size = obj.get_type.size;
        assert!(size < 256, "xcp_client currently supports only <256 byte values");
        let resp = self.short_upload(a2l_addr.addr, a2l_addr.ext, size as u8).await?;
        let value = resp[1..=get_type.size].to_vec();
        self.calibration_object_list[index.0].value = value;
        Ok(self.get_value_u64(index))
    }

    /// The value last read or written, as an unsigned integer
    pub fn get_value_u64(&mut self, index: XcpCalibrationObjectHandle) -> u64 {
        let obj = &self.calibration_object_list[index.0];
        obj.get_value_u64()
    }

    /// The value last read or written, as a signed integer
    pub fn get_value_i64(&mut self, index: XcpCalibrationObjectHandle) -> i64 {
        let obj = &self.calibration_object_list[index.0];
        obj.get_value_i64()
    }

    /// The value last read or written, as a floating point number
    pub fn get_value_f64(&mut self, index: XcpCalibrationObjectHandle) -> f64 {
        let obj = &self.calibration_object_list[index.0];
        let v = obj.get_value_u64();
        match obj.get_type.size {
            8 => {
                // Convert to f64
                f64::from_bits(v)
            }
            4 => {
                // Convert to f32, the shortest decimal representation of the f32 is kept ("0.301", not "0.3009999990463257"), as
                // A2lType::decode does
                let v = f32::from_bits(v as u32);
                v.to_string().parse().unwrap_or(v as f64)
            }
            _ => {
                error!("get_value_f64: size = {}", obj.get_type.size);
                0.0
            }
        }
    }

    //---------------------------------------------------------------------------------
    // Calibration page management

    /// Set all calibration segments to page 0, working page
    pub async fn init_calibration_segments(&mut self) -> Result<(), Box<dyn Error>> {
        let calseg_numbers = self.registry()?.cal_seg_list.0.iter().filter_map(|cal_seg| cal_seg.get_number()).collect::<Vec<u8>>();
        for number in &calseg_numbers {
            let ecu_page = self.get_ecu_page(*number).await?;
            let xcp_page = self.get_xcp_page(*number).await?;
            info!("Calibration segment {}: ecu_page={}, xcp_page={}", number, ecu_page, xcp_page);
        }

        // Set all segments to working page 0
        if calseg_numbers.len() > 0 {
            info!("Set ECU page access to working page for all segments");
            self.set_ecu_page(0).await?;
            info!("Set XCP page access to working page for all segments");
            self.set_xcp_page(0).await?;
        }

        Ok(())
    }

    /// Reset all calibration segments to their default values: copy the default page to the working page (COPY_CAL_PAGE)
    /// The EPK segment is skipped. The XCP access of every segment must be on the working page, otherwise nothing is reset.
    /// Returns the number of segments reset
    pub async fn reset_calibration_segments(&mut self) -> Result<usize, Box<dyn Error>> {
        let segments = self
            .registry()?
            .cal_seg_list
            .0
            .iter()
            .filter(|cal_seg| cal_seg.get_name() != "epk")
            .filter_map(|cal_seg| cal_seg.get_number().map(|number| (number, cal_seg.get_name().to_string())))
            .collect::<Vec<(u8, String)>>();

        // Check all segments first, a refused segment must not leave the others already reset
        for (number, name) in &segments {
            let xcp_page = self.get_xcp_page(*number).await.map_err(cal_pages_unsupported)?;
            if xcp_page != CAL_PAGE_WORKING {
                return Err(format!("Calibration segment {name}: XCP access is on the default page, set it to the working page first").into());
            }
        }
        for (number, name) in &segments {
            info!("Reset calibration segment {} (number={}) to its default values", name, number);
            self.copy_cal_page(*number, CAL_PAGE_DEFAULT, *number, CAL_PAGE_WORKING)
                .await
                .map_err(cal_pages_unsupported)?;
        }

        // The values of the calibration objects created before are uploaded again
        for i in 0..self.calibration_object_list.len() {
            let (addr, ext, size) = {
                let o = &self.calibration_object_list[i];
                (o.a2l_addr.addr, o.a2l_addr.ext, o.get_type.size)
            };
            let resp = self.short_upload(addr, ext, size as u8).await?;
            self.calibration_object_list[i].set_value(&resp[1..=size]);
        }

        Ok(segments.len())
    }

    //---------------------------------------------------------------------------------
    // Upload and Download of calibration data

    /// Load complete calibration segments from an Intel-HEX file.
    /// Empty segments and segments absent from the file are skipped. Partial data,
    /// conflicting overlaps, and address overflow are rejected before any XCP writes.
    /// Returns the number of segments loaded
    pub async fn load_calibration_segments_from_file<P: AsRef<std::path::Path>>(&mut self, bin_path: &P) -> Result<usize, Box<dyn Error>> {
        info!("Load calibration segments from file {}", bin_path.as_ref().display());

        // Read the Intel-Hex file
        let file_content = std::fs::read_to_string(bin_path)?;
        // Store whole records rather than allocating an address entry for every byte.
        // Convert addresses before sorting, since address records apply in file order.
        let mut hex_records = Vec::new();
        let mut base = 0u32;
        for record in ihex::Reader::new(&file_content) {
            match record? {
                ihex::Record::ExtendedLinearAddress(upper) => base = (upper as u32) << 16,
                ihex::Record::ExtendedSegmentAddress(segment) => base = (segment as u32) << 4,
                ihex::Record::Data { offset, value } => {
                    if value.is_empty() {
                        continue;
                    }
                    let start = base.checked_add(offset as u32).ok_or("Intel-HEX address overflow")?;
                    start.checked_add(value.len() as u32 - 1).ok_or("Intel-HEX address overflow")?;
                    hex_records.push((start, value));
                }
                ihex::Record::EndOfFile => break,
                _ => {}
            }
        }

        // Merge adjacent or overlapping records into sorted, disjoint ranges.
        // Sparse gaps stay unallocated; overlaps must contain identical bytes.
        hex_records.sort_unstable_by_key(|(address, _)| *address);
        let mut hex_ranges: Vec<(u32, Vec<u8>)> = Vec::new();
        for (address, data) in hex_records {
            // Sorting guarantees that only the last merged range can overlap
            // this record; all earlier ranges end before its starting address.
            if let Some((start, bytes)) = hex_ranges.last_mut() {
                // An exclusive end can be 2^32 when the final byte is at UINT32_MAX.
                let end = *start as u64 + bytes.len() as u64;
                if address as u64 <= end {
                    let offset = (address - *start) as usize;
                    let overlap = data.len().min(bytes.len() - offset);
                    if let Some(index) = data[..overlap].iter().zip(&bytes[offset..offset + overlap]).position(|(a, b)| a != b) {
                        let address = address + index as u32;
                        return Err(format!("Conflicting HEX data at address 0x{address:08X}").into());
                    }
                    // Contained duplicates add nothing; extending records add only their new tail.
                    bytes.extend_from_slice(&data[overlap..]);
                    continue;
                }
            }
            hex_ranges.push((address, data));
        }

        // Prepare every supplied segment before sending commands, so invalid data
        // in a later segment cannot leave earlier segments already downloaded.
        let mut downloads = Vec::new();
        for segment in &self.registry()?.cal_seg_list {
            let (seg_index, seg_name, seg_length, addr_ext, addr) = (segment.get_index(), segment.get_name(), segment.size, segment.addr_ext, segment.addr);
            if seg_length == 0 {
                continue;
            }
            let last = addr.checked_add(seg_length - 1).ok_or_else(|| format!("Calibration segment {seg_name} address overflow"))?;
            // Disjoint sorted ranges also have sorted ends, allowing a binary
            // search past all ranges that finish before this segment.
            let first = hex_ranges.partition_point(|(start, bytes)| *start as u64 + bytes.len() as u64 <= addr as u64);
            let mut data = Vec::new();
            for (start, bytes) in &hex_ranges[first..] {
                if *start > last {
                    break;
                }
                let begin = addr.saturating_sub(*start) as usize;
                // Clamp to the intersection. Its exclusive end needs u64 when
                // the segment's last byte is at address 0xFFFFFFFF.
                let end = (last as u64 + 1 - *start as u64).min(bytes.len() as u64) as usize;
                data.extend_from_slice(&bytes[begin..end]);
            }
            if data.is_empty() {
                warn!("  No data found in IHEX file for segment {} at address 0x{:08X}", seg_name, addr);
                continue;
            }
            // Disjoint ranges contain `seg_length` bytes only if no bytes are missing.
            if data.len() != seg_length as usize {
                return Err(format!(
                    "Incomplete HEX data for segment {seg_name} at 0x{addr:08X}: expected {seg_length} bytes, got {}",
                    data.len()
                )
                .into());
            }
            downloads.push((seg_index, seg_name, addr_ext, addr, data));
        }
        // Release the input image before potentially slow network transfers.
        drop(hex_ranges);
        drop(file_content);

        let segment_count = downloads.len();
        for (seg_index, seg_name, addr_ext, addr, data) in downloads {
            info!(" Load segment {} (index={} addr={}:0x{:08X} length={})", seg_name, seg_index, addr_ext, addr, data.len());
            self.set_mta(addr_ext, addr).await?;
            self.download_memory_block(&data).await?;
            debug!("  Downloaded {} bytes to segment {}", data.len(), seg_name);
        }

        Ok(segment_count)
    }

    // Save the working page data of all calibration segments to a HEX or BIN file
    // A BIN file is an XCPlite persistence file, it also contains the event list and the context list
    // contexts is the context list of the target (conv.contexts in the A2L file), events named <context>.<name> are written as events of this context
    // Returns the number of segments saved
    pub(crate) async fn save_calibration_segments_to_file<P: AsRef<std::path::Path>>(&mut self, bin_path: &P, contexts: &[ContextDescriptor]) -> Result<usize, Box<dyn Error>> {
        info!("Save calibration segments to file {}", bin_path.as_ref().display());

        // The file format is selected by the extension
        let Some(extension) = bin_path.as_ref().extension().map(|e| e.to_os_string()) else {
            return Err(format!("File name '{}' has no extension, use .hex or .bin", bin_path.as_ref().display()).into());
        };

        // First, collect all segment information from registry (immutable borrow)
        let cal_seg_info: Vec<_> = self
            .registry()?
            .cal_seg_list
            .into_iter()
            .map(|cal_seg| {
                (
                    cal_seg.get_index(),
                    cal_seg.get_number().unwrap_or(CALSEG_NUMBER_UNDEFINED),
                    cal_seg.size,
                    cal_seg.addr,
                    cal_seg.addr_ext,
                    cal_seg.get_name().to_string(),
                )
            })
            .collect();

        // Now upload data for each segment (mutable borrows of self)
        let mut cal_seg_desc: Vec<(CalSegDescriptor, Vec<u8>)> = Vec::new();
        for (index, number, size, addr, addr_ext, name) in cal_seg_info {
            self.set_mta(addr_ext, addr).await?;
            let data: Vec<u8> = self.upload_memory_block(size).await?;
            debug!("  Uploaded {} bytes from segment {}", data.len(), name);
            cal_seg_desc.push((
                CalSegDescriptor {
                    index,
                    size: size as u16,
                    addr,
                    app_id: 0,
                    number,
                    name,
                },
                data,
            ));
        }

        // If file extension is .hex
        if extension == "hex" {
            write_hex_file(&bin_path.as_ref().to_path_buf(), &cal_seg_desc)?;
        } else {
            let event_desc = self
                .registry()?
                .event_list
                .into_iter()
                .map(|event| {
                    // An event of a context is named <context>.<name> in the A2L file, it references its context by id
                    let full_name = event.get_name();
                    let context = full_name
                        .split_once('.')
                        .and_then(|(context_name, name)| contexts.iter().find(|c| c.name == context_name).map(|c| (c.id, name)));
                    let (context, name) = context.unwrap_or((0, full_name));
                    EventDescriptor {
                        id: event.id,
                        context,
                        cycle_time_ns: event.target_cycle_time_ns,
                        priority: 0,
                        app_id: 0,
                        name: name.to_string(),
                    }
                })
                .collect::<Vec<_>>();
            write_bin_file(&bin_path.as_ref().to_path_buf(), self.get_epk().unwrap_or(""), &event_desc, &cal_seg_desc, contexts)?;
        }

        info!("Successfully saved {} segment(s) to {}", cal_seg_desc.len(), bin_path.as_ref().display());

        Ok(cal_seg_desc.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use xcp_registry::{McAddress, McDimType, McObjectType, McSupportData, McValueType, Registry};

    // Registry as created from an ELF file (--elf): a calibration segment struct is one instance of a typedef
    fn struct_characteristic_registry() -> Registry {
        let mut reg = Registry::new();
        let cal = McSupportData::new(McObjectType::Characteristic);
        reg.add_typedef("parameters", 8).unwrap();
        reg.add_typedef_field("parameters", "period_ms", McDimType::new(McValueType::Ulong, 1, 1), cal.clone(), 0)
            .unwrap();
        reg.add_typedef_field("parameters", "counter_max", McDimType::new(McValueType::Uword, 1, 1), cal.clone(), 4)
            .unwrap();
        reg.instance_list
            .add_instance(
                "parameters",
                McDimType::new(McValueType::new_typedef("parameters"), 1, 1),
                cal,
                McAddress::new_a2l(0x1000, 0),
            )
            .unwrap();
        reg
    }

    fn new_client(reg: Registry) -> XcpClient {
        let addr: SocketAddr = "127.0.0.1:5555".parse().unwrap();
        let mut client = XcpClient::new(TransportProtocol::Udp, addr, addr);
        client.set_registry(reg);
        client
    }

    // A typedef instance is not a basic type value, it is not listed and calibrating it is an error, not a panic
    #[tokio::test]
    async fn create_calibration_object_of_struct_instance_fails() {
        let mut client = new_client(struct_characteristic_registry());
        assert!(client.find_characteristics(".*").is_empty());
        assert!(client.create_calibration_object("parameters").await.is_err());
    }

    // The flattened registry (main.rs flattens it after the A2L file is written) has the struct members as basic type values
    #[tokio::test]
    async fn create_calibration_object_of_flattened_struct_member() {
        let mut reg = struct_characteristic_registry();
        reg.flatten_typedefs();
        let mut client = new_client(reg);
        let mut names = client.find_characteristics(".*");
        names.sort();
        assert_eq!(names, vec!["parameters.counter_max".to_string(), "parameters.period_ms".to_string()]);
        let h = client.create_calibration_object("parameters.counter_max").await.unwrap();
        let o = client.get_calibration_object(h);
        assert_eq!(o.get_a2l_addr().addr, 0x1004);
        assert_eq!(o.get_a2l_type().size, 2);
    }

    // A characteristic has one calibration object, the object list does not grow when it is accessed again
    #[tokio::test]
    async fn create_calibration_object_twice_gives_the_same_object() {
        let mut reg = struct_characteristic_registry();
        reg.flatten_typedefs();
        let mut client = new_client(reg);
        let h1 = client.create_calibration_object("parameters.counter_max").await.unwrap();
        let h2 = client.create_calibration_object("parameters.period_ms").await.unwrap();
        let h3 = client.create_calibration_object("parameters.counter_max").await.unwrap();
        assert_eq!(h1.0, h3.0);
        assert_ne!(h1.0, h2.0);
        assert_eq!(client.calibration_object_list.len(), 2);
    }

    // Without a description of the target (registry) there are no characteristics, this is an error, not a panic
    #[tokio::test]
    async fn calibration_without_registry_fails() {
        let addr: SocketAddr = "127.0.0.1:5555".parse().unwrap();
        let mut client = XcpClient::new(TransportProtocol::Udp, addr, addr);
        assert!(client.find_characteristics(".*").is_empty());
        assert!(client.find_measurements(".*").is_empty());
        assert!(client.create_calibration_object("parameters.counter_max").await.is_err());
        assert!(client.save_calibration_segments_to_file(&PathBuf::from("no_registry.hex"), &[]).await.is_err());
    }

    // The file format of a parameter file is selected by its extension, a file name without is an error, not a panic
    #[tokio::test]
    async fn save_calibration_segments_without_file_extension_fails() {
        let mut client = new_client(struct_characteristic_registry());
        let e = client.save_calibration_segments_to_file(&PathBuf::from("no_extension"), &[]).await.unwrap_err();
        assert!(e.to_string().contains("has no extension"), "{}", e);
    }

    // Commands of a client which is not connected fail with an error, not with a panic
    #[tokio::test]
    async fn commands_without_connection_fail() {
        let mut client = new_client(struct_characteristic_registry());
        let e = client.short_upload(0x1000, 0, 4).await.unwrap_err();
        assert_eq!(e.downcast_ref::<XcpError>().map(|e| e.get_error_code()), Some(ERROR_NOT_CONNECTED));
        assert!(client.start_measurement().await.is_err());
        assert!(client.stop_measurement().await.is_err());
        assert!(client.disconnect().await.is_ok());
    }

    // The reset of the calibration segments needs a registry and a connection, the EPK segment alone needs no command
    #[tokio::test]
    async fn reset_calibration_segments_without_connection_fails() {
        let addr: SocketAddr = "127.0.0.1:5555".parse().unwrap();
        let mut client = XcpClient::new(TransportProtocol::Udp, addr, addr);
        assert!(client.reset_calibration_segments().await.is_err());

        let mut reg = Registry::new();
        reg.cal_seg_list.add_cal_seg_by_addr("epk".to_string(), Some(0), 0, 0x80000000, 8).unwrap();
        let mut client = new_client(reg);
        assert_eq!(client.reset_calibration_segments().await.unwrap(), 0);

        let mut reg = Registry::new();
        reg.cal_seg_list.add_cal_seg_by_addr("epk".to_string(), Some(0), 0, 0x80000000, 8).unwrap();
        reg.cal_seg_list.add_cal_seg_by_addr("params".to_string(), Some(1), 0, 0x80010000, 8).unwrap();
        let mut client = new_client(reg);
        let e = client.reset_calibration_segments().await.unwrap_err();
        assert_eq!(e.downcast_ref::<XcpError>().map(|e| e.get_error_code()), Some(ERROR_NOT_CONNECTED));
    }

    // HEX loader regressions: cargo test xcp_client::cal::tests::load_hex
    // Each test owns a separate fixture, removed by Drop even when an assertion fails.
    struct HexFixture(PathBuf);
    impl HexFixture {
        fn new(records: &[ihex::Record]) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!("xcplite-hex-test-{}-{}.hex", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            let fixture = Self(path);
            std::fs::write(&fixture.0, ihex::create_object_file_representation(records).unwrap()).unwrap();
            fixture
        }
    }
    impl Drop for HexFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn hex_record(offset: u16, bytes: &[u8]) -> ihex::Record {
        ihex::Record::Data { offset, value: bytes.to_vec() }
    }

    // Only the reply channel is simulated. Parsing, segment assembly, serialization,
    // and actual UDP command transmission all use production code.
    async fn load_hex_fixture(fixture: &HexFixture, segments: &[(u32, u32)]) -> (Result<(), Box<dyn Error>>, Vec<Vec<u8>>) {
        let mut registry = Registry::new();
        for (index, &(address, size)) in segments.iter().enumerate() {
            registry
                .cal_seg_list
                .add_cal_seg_by_addr(format!("segment{index}"), Some(index as u8), 0, address, size)
                .unwrap();
        }
        let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let mut client = XcpClient::new(TransportProtocol::Udp, peer.local_addr().unwrap(), socket.local_addr().unwrap());
        // A 128-byte CTO leaves 126 bytes per DOWNLOAD. Larger fixtures exercise
        // chunking through the same peer as the segment reconstruction tests.
        client.max_cto_size = 128;
        client.set_registry(registry);
        client.socket = Some(XcpSocket::Udp(Arc::new(socket)));
        let (acknowledge, receiver) = mpsc::channel(1);
        client.rx_cmd_resp = Some(receiver);
        let (finish, mut finished) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let mut commands = Vec::new();
            let mut packet = [0u8; 512];
            loop {
                tokio::select! {
                    _ = &mut finished => break,
                    result = peer.recv_from(&mut packet) => {
                        let (length, _) = result.unwrap();
                        assert!(length >= 5);
                        assert_eq!(u16::from_le_bytes([packet[0], packet[1]]) as usize, length - 4);
                        commands.push(packet[4..length].to_vec());
                        acknowledge.send(vec![0xFF]).await.unwrap();
                    }
                }
            }
            commands
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            let result = client.load_calibration_segments_from_file(&fixture.0).await.map(|_| ());
            finish.send(()).unwrap();
            (result, server.await.unwrap())
        })
        .await
        .expect("HEX test timed out")
    }

    fn downloaded_hex_data(commands: &[Vec<u8>]) -> BTreeMap<u32, u8> {
        let mut address = 0u64;
        let mut bytes = BTreeMap::new();
        for command in commands {
            match command[0] {
                CC_SET_MTA => {
                    assert_eq!(command.len(), 8);
                    address = u32::from_le_bytes(command[4..8].try_into().unwrap()) as u64;
                }
                CC_DOWNLOAD => {
                    assert_eq!(command[1] as usize, command.len() - 2);
                    for &byte in &command[2..] {
                        assert!(address <= u32::MAX as u64);
                        bytes.insert(address as u32, byte);
                        address += 1;
                    }
                }
                other => panic!("unexpected command {other}"),
            }
        }
        bytes
    }

    fn expected_hex_data(address: u32, values: &[u8]) -> BTreeMap<u32, u8> {
        values.iter().enumerate().map(|(index, &byte)| (address + index as u32, byte)).collect()
    }

    #[tokio::test]
    async fn load_hex_round_trip_restores_all_records() {
        let fixture = HexFixture::new(&[ihex::Record::EndOfFile]);
        let data: Vec<u8> = (0..93).collect();
        // The real writer emits three records (32 + 32 + 29 bytes).
        // Restoring all 93 bytes catches the original first-record-only bug.
        let descriptor = CalSegDescriptor {
            index: 0,
            size: 93,
            addr: 0x1000,
            app_id: 0,
            number: 0,
            name: "hex_test".into(),
        };
        write_hex_file(&fixture.0, &[(descriptor, data.clone())]).unwrap();
        let (result, commands) = load_hex_fixture(&fixture, &[(0x1000, 93)]).await;
        result.unwrap();
        assert_eq!(downloaded_hex_data(&commands), expected_hex_data(0x1000, &data));
    }

    #[tokio::test]
    async fn load_hex_large_segment_advances_mta_across_downloads() {
        let fixture = HexFixture::new(&[ihex::Record::EndOfFile]);
        // Vary the bytes so skipped, repeated, or reordered chunks change the result.
        let data: Vec<u8> = (0..300).map(|index| index as u8).collect();
        let address = 0x1000;
        let descriptor = CalSegDescriptor {
            index: 0,
            size: 300,
            addr: address,
            app_id: 0,
            number: 0,
            name: "large_hex_test".into(),
        };
        // The writer emits 32-byte HEX records. The loader must assemble them
        // before splitting the segment into protocol-sized DOWNLOAD commands.
        write_hex_file(&fixture.0, &[(descriptor, data.clone())]).unwrap();
        let (result, commands) = load_hex_fixture(&fixture, &[(address, 300)]).await;
        result.unwrap();

        // The helper uses MAX_CTO=128; two header bytes leave 126 payload bytes.
        // Thus 300 bytes require 126 + 126 + 48, with only one initial SET_MTA.
        assert_eq!(commands.len(), 4, "expected one SET_MTA and three DOWNLOAD commands");
        assert_eq!(commands.iter().filter(|command| command[0] == CC_SET_MTA).count(), 1);
        assert_eq!(commands[0][0], CC_SET_MTA);
        assert_eq!(u32::from_le_bytes(commands[0][4..8].try_into().unwrap()), address);
        // Replay each DOWNLOAD's byte count as a peer advances its MTA, checking
        // the expected position after every chunk rather than only the final sum.
        let mut mta = address;
        for (command, expected_mta) in commands[1..].iter().zip([address + 126, address + 252, address + 300]) {
            assert_eq!(command[0], CC_DOWNLOAD);
            mta += command[1] as u32;
            assert_eq!(mta, expected_mta, "incorrect MTA advancement between chunks");
        }
        // Check all 300 bytes at their expected addresses across chunk boundaries.
        assert_eq!(downloaded_hex_data(&commands), expected_hex_data(address, &data));
    }

    #[tokio::test]
    async fn load_hex_out_of_order_records_are_assembled_by_address() {
        let data: Vec<u8> = (0..48).collect();
        let fixture = HexFixture::new(&[
            hex_record(0x1020, &data[32..]),
            hex_record(0x1000, &data[..16]),
            hex_record(0x1010, &data[16..32]),
            ihex::Record::EndOfFile,
        ]);
        let (result, commands) = load_hex_fixture(&fixture, &[(0x1000, 48)]).await;
        result.unwrap();
        assert_eq!(downloaded_hex_data(&commands), expected_hex_data(0x1000, &data));
    }

    #[tokio::test]
    async fn load_hex_identical_overlaps_are_allowed() {
        let complete = hex_record(0x1000, &[1, 2, 3, 4]);
        let overlap = hex_record(0x1002, &[3, 4]);
        // Identical bytes are harmless regardless of record order.
        for records in [[complete.clone(), overlap.clone(), ihex::Record::EndOfFile], [overlap, complete, ihex::Record::EndOfFile]] {
            let fixture = HexFixture::new(&records);
            let (result, commands) = load_hex_fixture(&fixture, &[(0x1000, 4)]).await;
            result.unwrap();
            assert_eq!(downloaded_hex_data(&commands), expected_hex_data(0x1000, &[1, 2, 3, 4]));
        }
    }

    #[tokio::test]
    async fn load_hex_conflicting_overlaps_are_rejected() {
        let complete = hex_record(0x1000, &[1, 2, 3, 4]);
        let conflict = hex_record(0x1002, &[0xEE, 4]);
        // A conflicting byte must fail before any writes, not depend on which
        // record happens to occur last in the file.
        for records in [[complete.clone(), conflict.clone(), ihex::Record::EndOfFile], [conflict, complete, ihex::Record::EndOfFile]] {
            let fixture = HexFixture::new(&records);
            let (result, commands) = load_hex_fixture(&fixture, &[(0x1000, 4)]).await;
            let error = result.expect_err("conflicting HEX data reported success");
            assert_eq!(error.to_string(), "Conflicting HEX data at address 0x00001002");
            assert!(commands.is_empty(), "conflicting HEX data changed calibration values");
        }
    }

    #[tokio::test]
    async fn load_hex_overlaps_can_contain_or_extend_records() {
        // Combine a contained duplicate, a partial overlap extending the tail,
        // and an empty record. Only the six distinct bytes should be downloaded.
        let fixture = HexFixture::new(&[
            hex_record(0x1002, &[3, 4, 5, 6]),
            hex_record(0x1001, &[2, 3]),
            hex_record(0x1000, &[]),
            hex_record(0x1000, &[1, 2]),
            hex_record(0x1000, &[1, 2, 3, 4]),
            hex_record(0x1000, &[1, 2, 3, 4]),
            ihex::Record::EndOfFile,
        ]);
        let (result, commands) = load_hex_fixture(&fixture, &[(0x1000, 6)]).await;
        result.unwrap();
        assert_eq!(downloaded_hex_data(&commands), expected_hex_data(0x1000, &[1, 2, 3, 4, 5, 6]));
    }

    #[tokio::test]
    async fn load_hex_sparse_ranges_preserve_large_gaps() {
        // Widely separated addresses must not allocate or fill the gap between them.
        let fixture = HexFixture::new(&[
            hex_record(0x1000, &[1, 2, 3, 4]),
            ihex::Record::ExtendedLinearAddress(0xFFFF),
            hex_record(0xFFFF, &[9]),
            ihex::Record::EndOfFile,
        ]);
        let (result, commands) = load_hex_fixture(&fixture, &[(0x1000, 4), (u32::MAX, 1)]).await;
        result.unwrap();
        let mut expected = expected_hex_data(0x1000, &[1, 2, 3, 4]);
        expected.insert(u32::MAX, 9);
        assert_eq!(downloaded_hex_data(&commands), expected);
    }

    #[tokio::test]
    async fn load_hex_record_can_cover_multiple_segments() {
        // One HEX record contains both registered segments and extra bytes.
        // The 16-byte gap at 0x1020..0x1030 must not be written to the target.
        let data: Vec<u8> = (0..64).collect();
        let fixture = HexFixture::new(&[hex_record(0x1000, &data), ihex::Record::EndOfFile]);
        let (result, commands) = load_hex_fixture(&fixture, &[(0x1010, 16), (0x1030, 16)]).await;
        result.unwrap();
        // Continuing from the first segment's MTA would write into the gap.
        // Each segment therefore needs its own SET_MTA with the correct base.
        let mta_commands: Vec<_> = commands.iter().filter(|command| command[0] == CC_SET_MTA).collect();
        assert_eq!(mta_commands.len(), 2, "each separated segment must set its own MTA");
        assert_eq!(u32::from_le_bytes(mta_commands[0][4..8].try_into().unwrap()), 0x1010);
        assert_eq!(u32::from_le_bytes(mta_commands[1][4..8].try_into().unwrap()), 0x1030);
        // Check each segment separately, then rule out writes outside those ranges.
        let downloaded = downloaded_hex_data(&commands);
        assert_eq!(downloaded.range(0x1010..0x1020).map(|(_, byte)| *byte).collect::<Vec<_>>(), data[16..32]);
        assert_eq!(downloaded.range(0x1030..0x1040).map(|(_, byte)| *byte).collect::<Vec<_>>(), data[48..64]);
        assert_eq!(downloaded.len(), 32, "the gap between segments must not be downloaded");
    }

    #[tokio::test]
    async fn load_hex_linear_address_boundary_is_preserved() {
        let data: Vec<u8> = (0..64).collect();
        // A segment can cross a 64 KiB boundary and require two address records.
        let fixture = HexFixture::new(&[
            ihex::Record::ExtendedLinearAddress(0x1234),
            hex_record(0xFFE0, &data[..32]),
            ihex::Record::ExtendedLinearAddress(0x1235),
            hex_record(0, &data[32..]),
            ihex::Record::EndOfFile,
        ]);
        let (result, commands) = load_hex_fixture(&fixture, &[(0x1234FFE0, 64)]).await;
        result.unwrap();
        assert_eq!(downloaded_hex_data(&commands), expected_hex_data(0x1234FFE0, &data));
    }

    #[tokio::test]
    async fn load_hex_segment_addresses_are_supported() {
        let fixture = HexFixture::new(&[ihex::Record::ExtendedSegmentAddress(0x1000), hex_record(0x20, &[1, 2, 3, 4]), ihex::Record::EndOfFile]);
        let (result, commands) = load_hex_fixture(&fixture, &[(0x10020, 4)]).await;
        result.unwrap();
        assert_eq!(downloaded_hex_data(&commands), expected_hex_data(0x10020, &[1, 2, 3, 4]));
    }

    #[tokio::test]
    async fn load_hex_incomplete_segments_fail_before_any_writes() {
        // Exercise a missing tail, missing start, and interior hole. The complete
        // first segment must remain untouched when the later segment is invalid.
        for incomplete in [
            vec![hex_record(0x2000, &[0, 1])],
            vec![hex_record(0x2001, &[1, 2, 3])],
            vec![hex_record(0x2000, &[0, 1]), hex_record(0x2003, &[3])],
        ] {
            let mut records = vec![hex_record(0x1000, &[1, 2, 3, 4])];
            records.extend(incomplete);
            records.push(ihex::Record::EndOfFile);
            let fixture = HexFixture::new(&records);
            let (result, commands) = load_hex_fixture(&fixture, &[(0x1000, 4), (0x2000, 4)]).await;
            let error = result.expect_err("incomplete segment reported success").to_string();
            assert!(error.contains("Incomplete HEX data") && error.contains("segment1"), "unexpected error: {error}");
            assert!(commands.is_empty(), "validation failure changed calibration data");
        }
    }

    #[tokio::test]
    async fn load_hex_absent_segments_are_still_skipped() {
        // Partial input is an error, but an entirely omitted segment is still skipped.
        let fixture = HexFixture::new(&[hex_record(0x1000, &[1, 2, 3, 4]), ihex::Record::EndOfFile]);
        let (result, commands) = load_hex_fixture(&fixture, &[(0x1000, 4), (0x2000, 4)]).await;
        result.unwrap();
        assert_eq!(downloaded_hex_data(&commands), expected_hex_data(0x1000, &[1, 2, 3, 4]));
    }

    #[tokio::test]
    async fn load_hex_zero_length_segments_are_skipped() {
        let fixture = HexFixture::new(&[hex_record(0x1000, &[1, 2, 3, 4]), ihex::Record::EndOfFile]);
        // Even at the last address, an empty segment requires no range arithmetic
        // or commands, whether or not the HEX file has data at its base address.
        let (result, commands) = load_hex_fixture(&fixture, &[(0x1000, 0), (u32::MAX, 0)]).await;
        result.unwrap();
        assert!(commands.is_empty(), "zero-length segments generated commands");

        // Skipping an empty segment must still allow subsequent segments to load.
        let (result, commands) = load_hex_fixture(&fixture, &[(u32::MAX, 0), (0x1000, 4)]).await;
        result.unwrap();
        assert_eq!(commands.len(), 2, "expected SET_MTA and DOWNLOAD only for the nonempty segment");
        assert_eq!(downloaded_hex_data(&commands), expected_hex_data(0x1000, &[1, 2, 3, 4]));
    }

    #[tokio::test]
    async fn load_hex_addresses_must_not_wrap() {
        let fixture = HexFixture::new(&[ihex::Record::ExtendedLinearAddress(0xFFFF), hex_record(0xFFFF, &[1, 2]), ihex::Record::EndOfFile]);
        let (result, commands) = load_hex_fixture(&fixture, &[(u32::MAX, 1)]).await;
        assert!(result.is_err());
        assert!(commands.is_empty());
        let fixture = HexFixture::new(&[ihex::Record::ExtendedLinearAddress(0xFFFF), hex_record(0xFFFF, &[1]), ihex::Record::EndOfFile]);
        let (result, commands) = load_hex_fixture(&fixture, &[(u32::MAX, 2)]).await;
        assert!(result.is_err());
        assert!(commands.is_empty());
        let (result, commands) = load_hex_fixture(&fixture, &[(u32::MAX, 1)]).await;
        result.unwrap();
        assert_eq!(downloaded_hex_data(&commands), expected_hex_data(u32::MAX, &[1]));
    }

    // Curves and maps with their axes, and the axes themselves, are calibration parameters
    #[test]
    fn axes_are_calibration_parameters() {
        use xcp_registry::{McAddress, McDimType, McInstance, McObjectType, McSupportData, McValueType};
        let mut reg = xcp_registry::Registry::new();
        let mut add = |name: &'static str, object_type: McObjectType, dim: (u16, u16), support: McSupportData, addr: u32| {
            let mut support = support;
            support.object_type = object_type;
            reg.instance_list.push(McInstance::new(
                name,
                McDimType::new(McValueType::Float32Ieee, dim.0, dim.1),
                support,
                McAddress::new_a2l(addr, 0),
            ));
        };
        let support = || McSupportData::new(McObjectType::Characteristic).set_min(Some(0.0)).set_max(Some(100.0));
        add(
            "params.curve",
            McObjectType::Characteristic,
            (8, 1),
            support().set_x_axis_ref(Some("params.curve_axis")),
            0x8001_0000,
        );
        add("params.curve_axis", McObjectType::Axis, (8, 1), support(), 0x8001_0020);
        add(
            "params.map",
            McObjectType::Characteristic,
            (3, 4),
            support().set_x_axis_conv(Some("NO_COMPU_METHOD")).set_y_axis_ref(Some("params.curve_axis")),
            0x8001_0040,
        );
        add("params.delay_us", McObjectType::Characteristic, (1, 1), support(), 0x8001_0080);
        let addr: std::net::SocketAddr = "127.0.0.1:5555".parse().unwrap();
        let mut client = XcpClient::new(TransportProtocol::Udp, addr, addr);
        client.set_registry(reg);

        let mut names = client.find_characteristics(".");
        names.sort();
        assert_eq!(names, ["params.curve", "params.curve_axis", "params.delay_us", "params.map"]);
        assert_eq!(client.is_characteristic("params.curve_axis"), Some(true));

        let curve = client.parameter_info("params.curve").unwrap();
        assert_eq!((curve.dim, curve.axis), ([8, 1], false));
        assert_eq!(curve.axes, [Some(XcpAxis::Shared("params.curve_axis".to_string())), None]);
        let axis = client.parameter_info("params.curve_axis").unwrap();
        assert_eq!((axis.dim, axis.axis, axis.axes.clone()), ([8, 1], true, [None, None]));
        let map = client.parameter_info("params.map").unwrap();
        assert_eq!(map.dim, [3, 4]);
        assert_eq!(
            map.axes,
            [Some(XcpAxis::Fixed("NO_COMPU_METHOD".to_string())), Some(XcpAxis::Shared("params.curve_axis".to_string()))]
        );
        assert_eq!(client.parameter_info("params.delay_us").unwrap().axes, [None, None]);

        assert_eq!(client.describe_parameter("params.curve").unwrap(), "curve [8], x axis shared params.curve_axis");
        assert_eq!(client.describe_parameter("params.curve_axis").unwrap(), "axis [8]");
        assert_eq!(client.describe_parameter("params.map").unwrap(), "map [3x4], x axis fixed, y axis shared params.curve_axis");
        assert_eq!(client.describe_parameter("params.delay_us"), None);
        assert_eq!(client.describe_parameter("params.unknown"), None);
    }
}
