use core_foundation::{
    base::{CFType, TCFType},
    string::CFString,
};
use io_kit_sys::{
    IOObjectRelease, IORegistryEntryCreateCFProperty, IORegistryEntryIDMatching,
    IOServiceGetMatchingService, kIOMasterPortDefault,
};

pub(super) fn usb_product(registry_entry_id: u64) -> Option<String> {
    // SAFETY: IOKit consumes the matching dictionary and returns an owned service handle.
    let service = unsafe {
        let matching = IORegistryEntryIDMatching(registry_entry_id);
        if matching.is_null() {
            return None;
        }
        IOServiceGetMatchingService(kIOMasterPortDefault, matching)
    };
    if service == 0 {
        return None;
    }

    // A recursive property search can find the hub's kUSBProductString before
    // the device's own USB Product Name. Read only the device's properties.
    let product = ["kUSBProductString", "USB Product Name"]
        .into_iter()
        .find_map(|property| {
            let key = CFString::from_static_string(property);
            // SAFETY: The service and key are live. A non-null result is owned.
            let value = unsafe {
                IORegistryEntryCreateCFProperty(
                    service,
                    key.as_concrete_TypeRef(),
                    std::ptr::null(),
                    0,
                )
            };
            if value.is_null() {
                return None;
            }
            // SAFETY: Transfer ownership of the non-null Core Foundation property.
            let value = unsafe { CFType::wrap_under_create_rule(value) };
            value
                .downcast_into::<CFString>()
                .map(|value| value.to_string())
                .filter(|value| !value.trim().is_empty())
        });
    // SAFETY: Release the owned service after all property reads are complete.
    unsafe { IOObjectRelease(service) };
    product
}
