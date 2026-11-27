//! Diagnostic: list every Delcom footswitch and dump its identifying info.
//! Run with `cargo run --example probe`.

use hidapi::HidApi;

fn main() {
    let api = HidApi::new().expect("hid init");
    for info in api.device_list().filter(|d| d.vendor_id() == 0x0FC5 && d.product_id() == 0xB080) {
        println!("path      {:?}", info.path());
        println!("serial    {:?}", info.serial_number());
        println!("product   {:?}", info.product_string());
        println!("usage     {:04X}:{:04X} iface {}", info.usage_page(), info.usage(), info.interface_number());
        match info.open_device(&api) {
            Ok(dev) => {
                for id in [10u8, 100] {
                    let mut buf = [0u8; 16];
                    buf[0] = id;
                    match dev.get_feature_report(&mut buf) {
                        Ok(n) => println!("feature {id:3}: {:02X?}", &buf[..n]),
                        Err(e) => println!("feature {id:3}: error {e}"),
                    }
                }
            }
            Err(e) => println!("open failed: {e}"),
        }
        println!();
    }
}
