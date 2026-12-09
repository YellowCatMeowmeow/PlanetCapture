use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use planetcapture_core::{
    inspect_ser_file, mark_ser_pixels_little_endian, repair_incomplete_ser_file,
};

fn main() -> ExitCode {
    let mut arguments = std::env::args_os().skip(1);
    let first = arguments.next();
    let second = arguments.next();
    if arguments.next().is_some() || first.is_none() {
        usage();
        return ExitCode::from(2);
    }
    let (option, path) = match second {
        Some(path) => (first.unwrap(), path),
        None => (OsString::new(), first.unwrap()),
    };
    let path = PathBuf::from(path);
    let inspection = inspect_ser_file(&path);
    if !inspection.valid_header {
        eprintln!("Cannot repair: {}", inspection.message);
        return ExitCode::FAILURE;
    }
    if option == "--inspect" {
        println!(
            "SER {}x{} depth={} frames={} pixels={} finalized={}. {}",
            inspection.format.width,
            inspection.format.height,
            inspection.format.pixel_depth_per_plane,
            inspection.declared_frames,
            if inspection.format.little_endian_pixels {
                "little-endian"
            } else {
                "big-endian"
            },
            if inspection.finalized { "yes" } else { "no" },
            inspection.message
        );
        return ExitCode::SUCCESS;
    }
    if option == "--mark-little-endian" {
        let result = mark_ser_pixels_little_endian(&path);
        if result.changed || inspection.format.little_endian_pixels {
            println!("{}", result.message);
            return ExitCode::SUCCESS;
        }
        eprintln!("Repair failed: {}", result.message);
        return ExitCode::FAILURE;
    }
    if !option.is_empty() {
        eprintln!("Unknown option: {}", option.to_string_lossy());
        return ExitCode::from(2);
    }
    if inspection.finalized {
        println!("No repair needed: {}", inspection.message);
        return ExitCode::SUCCESS;
    }
    let result = repair_incomplete_ser_file(&path);
    if !result.repaired {
        eprintln!("Repair failed: {}", result.message);
        return ExitCode::FAILURE;
    }
    print!("Recovered {} frames", result.recovered_frames);
    if result.discarded_bytes > 0 {
        print!(
            "; discarded {} bytes from a partial final frame",
            result.discarded_bytes
        );
    }
    println!(". {}", result.message);
    ExitCode::SUCCESS
}

fn usage() {
    eprintln!("Usage:");
    eprintln!("  planetcapture_ser_repair <capture.ser>");
    eprintln!("  planetcapture_ser_repair --inspect <capture.ser>");
    eprintln!("  planetcapture_ser_repair --mark-little-endian <capture.ser>");
}
