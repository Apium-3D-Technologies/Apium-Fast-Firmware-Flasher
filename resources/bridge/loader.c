// FFF 16U2 USB loader. Implements the page subset of FLIP used by FFF.
// Runs only in the upper 4096 bytes. No EEPROM, fuse or boot writes.
#include <avr/boot.h>
#include <avr/interrupt.h>
#include <avr/wdt.h>
#include <util/delay.h>
#include <LUFA/Drivers/USB/USB.h>

static const uint8_t PROGMEM device[] = {
    18,1,0,2,0,0,0,8,0x09,0x12,1,0,0,0x16,0,1,USE_INTERNAL_SERIAL,1
};
static const uint8_t PROGMEM config[] = {
    9,2,27,0,1,1,0,0x80,250,
    9,4,0,0,0,0xfe,1,2,0,
    9,0x21,3,0,0,176,0,0x10,1
};
static const USB_Descriptor_String_t PROGMEM lang = USB_STRING_DESCRIPTOR_ARRAY(0x0409);
static const USB_Descriptor_String_t PROGMEM name = USB_STRING_DESCRIPTOR(L"FFF 16U2 Loader");

uint16_t CALLBACK_USB_GetDescriptor(uint16_t value, uint16_t index, const void **out) {
    (void)index;
    switch (value) {
        case 0x0100: *out = device; return sizeof device;
        case 0x0200: *out = config; return sizeof config;
        case 0x0300: *out = &lang; return pgm_read_byte(&lang);
        case 0x0301: *out = &name; return pgm_read_byte(&name);
        default: return NO_DESCRIPTOR;
    }
}

static uint8_t frame[176];
static uint16_t address;
static bool readable, exit_pending, restart;

static bool download(uint16_t len) {
    readable = false;
    if (!len && exit_pending) { restart = true; return true; }
    exit_pending = false;
    if (len == 3 && frame[0] == 4 && frame[1] == 3 && frame[2] == 0) {
        exit_pending = true;
        return true;
    }
    if (len < 6 || frame[1]) return false;
    address = ((uint16_t)frame[2]<<8) | frame[3];
    if (address >= 0x3000 || (address & 127) || frame[4] != frame[2] ||
        frame[5] != frame[3]+127) return false;
    if (len == 6 && frame[0] == 3) { readable = true; return true; }
    if (len != sizeof(frame) || frame[0] != 1) return false;
    cli();
    boot_page_erase(address);
    boot_spm_busy_wait();
    for (uint8_t i=0; i<128; i+=2) {
        uint16_t word = frame[i+32] | ((uint16_t)frame[i+33] << 8);
        boot_page_fill(address+i,word);
    }
    boot_page_write(address);
    boot_spm_busy_wait();
    boot_rww_enable();
    sei();
    return true;
}

void EVENT_USB_Device_ControlRequest(void) {
    uint16_t len = USB_ControlRequest.wLength;
    if (USB_ControlRequest.wIndex) return;
    if (USB_ControlRequest.bmRequestType == 0x21 && USB_ControlRequest.bRequest == 1 && len <= sizeof(frame)) {
        Endpoint_ClearSETUP();
        if ((len && Endpoint_Read_Control_Stream_LE(frame,len) != ENDPOINT_RWCSTREAM_NoError)
            || !download(len)) { Endpoint_StallTransaction(); return; }
        Endpoint_ClearStatusStage();
    } else if (USB_ControlRequest.bmRequestType == 0xa1) {
        if (USB_ControlRequest.bRequest == 2 && len == 128 && readable) {
            memcpy_P(frame, (const void *)address, 128);
            readable = false;
        } else if (USB_ControlRequest.bRequest == 3 && len == 6) {
            memset(frame,0,6);
            frame[4] = 5;
        } else return;
        Endpoint_ClearSETUP();
        Endpoint_Write_Control_Stream_LE(frame,len);
        Endpoint_ClearOUT();
    }
}

int main(void) {
    cli();
    MCUSR = 0;
    wdt_disable();
    MCUCR = _BV(IVCE);
    MCUCR = _BV(IVSEL);
    USB_Init(USB_OPT_REG_ENABLED | USB_OPT_AUTO_PLL);
    sei();
    while (!restart) USB_USBTask();
    _delay_ms(25);
    USB_Disable();
    wdt_enable(WDTO_250MS);
    for (;;) {}
}
