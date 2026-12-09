#[cfg(windows)]
fn main() {
    use planetcapture_core::{PlayerOneDriver, PlayerOneFilterWheel};

    match PlayerOneDriver::available_cameras() {
        Ok(cameras) if cameras.is_empty() => println!("Player One cameras: none"),
        Ok(cameras) => {
            println!("Player One cameras: {}", cameras.len());
            for camera in cameras {
                println!(
                    "  {} | {} | {}",
                    camera.id, camera.display_name, camera.driver_name
                );
            }
        }
        Err(error) => println!("Player One camera probe failed: {error}"),
    }

    match PlayerOneFilterWheel::available_wheels() {
        Ok(wheels) if wheels.is_empty() => println!("Player One filter wheels: none"),
        Ok(wheels) => {
            println!("Player One filter wheels: {}", wheels.len());
            for wheel in wheels {
                println!(
                    "  {} | {} | {} positions | SN {}",
                    wheel.id, wheel.name, wheel.position_count, wheel.serial_number
                );
            }
        }
        Err(error) => println!("Player One filter wheel probe failed: {error}"),
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Player One native SDK probing is supported on Windows only");
}
