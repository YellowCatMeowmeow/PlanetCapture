use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let arguments: Vec<String> = env::args().skip(1).collect();
    if arguments.first().is_some_and(|value| value == "--batch") {
        run_transit(&arguments);
    } else {
        run_stack(&arguments);
    }
}

fn run_stack(arguments: &[String]) {
    let session = arguments
        .first()
        .map(PathBuf::from)
        .expect("session path");
    let output = arguments
        .iter()
        .position(|value| value == "/outputdirectory")
        .and_then(|index| arguments.get(index + 1))
        .map(PathBuf::from)
        .expect("output directory");
    fs::create_dir_all(&output).expect("create output");
    let bytes = fs::read(&session).expect("read session");
    let text = String::from_utf8_lossy(&bytes);
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("file ") {
            continue;
        }
        let input = PathBuf::from(trimmed["file ".len()..].trim());
        let stem = input
            .file_stem()
            .expect("input stem")
            .to_string_lossy();
        fs::write(output.join(format!("{stem}_stack.tif")), b"mock TIFF")
            .expect("write stack");
    }
}

fn run_transit(arguments: &[String]) {
    let input = arguments
        .get(1)
        .map(PathBuf::from)
        .expect("batch input");
    let subfolder = arguments
        .iter()
        .position(|value| value == "--output-subfolder")
        .and_then(|index| arguments.get(index + 1))
        .expect("output subfolder");
    let result = input.join(subfolder);
    fs::create_dir_all(&result).expect("create transit result");
    let mut summary = String::from("file,status\n");
    let mut files = fs::read_dir(&input)
        .expect("read batch input")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| is_capture(path))
        .collect::<Vec<_>>();
    files.sort();
    for file in files {
        summary.push_str(&format!("{},ok\n", file.display()));
    }
    fs::write(result.join("batch_summary.csv"), summary).expect("write summary");
}

fn is_capture(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("ser") || extension.eq_ignore_ascii_case("avi")
    })
}
