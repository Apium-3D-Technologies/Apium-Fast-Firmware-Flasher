// FFF Bridge for ATmega16U2. Build one application per board wiring.
#include <avr/interrupt.h>
#include <avr/pgmspace.h>
#include <avr/power.h>
#include <avr/wdt.h>
#include <util/delay.h>
#include <LUFA/Drivers/USB/USB.h>

#include "settings.h"
#if MODEL == 1
#define PRODUCT L"FFF Due Bridge"
#elif MODEL == 2
#define PRODUCT L"FFF Uno Bridge"
#elif MODEL == 3
#define PRODUCT L"FFF Mega Bridge"
#else
#error Missing board model
#endif

static uint8_t device[] = {
    18, DTYPE_Device, 0, 2, 2, 0, 0, 8, 0x09, 0x12, 1, 0, MODEL, 0x16, 1, 2, 3, 1
};
static const uint8_t PROGMEM config[] = {
    9, DTYPE_Configuration, 62, 0, 2, 1, 0, 0x80, 250,
    9, DTYPE_Interface, 0, 0, 1, 2, 2, 1, 0,
    5, 0x24, 0, 0x10, 1, // CDC 1.10
    4, 0x24, 2, 2,       // ACM line coding
    5, 0x24, 6, 0, 1,    // Union
    7, DTYPE_Endpoint, 0x82, 3, 8, 0, 16,
    9, DTYPE_Interface, 1, 0, 2, 10, 0, 0, 0,
    7, DTYPE_Endpoint, 4, 2, 64, 0, 0,
    7, DTYPE_Endpoint, 0x83, 2, 64, 0, 0
};
static const USB_Descriptor_String_t PROGMEM lang = USB_STRING_DESCRIPTOR_ARRAY(0x0409);
static const USB_Descriptor_String_t PROGMEM product = USB_STRING_DESCRIPTOR(PRODUCT);
static const USB_Descriptor_String_t PROGMEM maker = USB_STRING_DESCRIPTOR(L"FFF");

uint16_t CALLBACK_USB_GetDescriptor(uint16_t value, uint16_t index, const void **out, uint8_t *space) {
    (void)index;
    *space = MEMSPACE_FLASH;
    if (active < 2 && value >= 0x301 && value <= 0x303) {
        *space = MEMSPACE_EEPROM;
        *out = SLOT(active) + (value-0x301)*FIELD;
        return eeprom_read_byte(*out);
    }
    switch (value) {
        case 0x0100: *space = MEMSPACE_RAM; *out = device; return sizeof device;
        case 0x0200: *out = config; return sizeof config;
        case 0x0300: *out = &lang; return pgm_read_byte(&lang);
        case 0x0301: *out = &maker; return pgm_read_byte(&maker);
        case 0x0302: *out = &product; return pgm_read_byte(&product);
        default: return NO_DESCRIPTOR;
    }
}

static USB_ClassInfo_CDC_Device_t cdc = { .Config = {
    .ControlInterfaceNumber = 0,
    .NotificationEndpoint = {.Address=0x82, .Size=8, .Banks=1},
    .DataINEndpoint = {.Address=0x83, .Size=64, .Banks=1},
    .DataOUTEndpoint = {.Address=4, .Size=64, .Banks=1}
} };

static uint8_t pulse, step;
static uint16_t window;
static bool dtr, maintenance, dfu;
static volatile uint8_t head, tail;
static uint16_t received;
static bool editing, greet;

#define STR_IMPL(x) #x
#define MODEL_STR(x) STR_IMPL(x)
static void reply(const char *text) {
    CDC_Device_SendString(&cdc, text);
    CDC_Device_Flush(&cdc);
}

static void edit_settings(void) {
    if (greet) {
        greet = false;
        reply("FFF16/" MODEL_STR(MODEL) "\n");
    }
    int16_t byte = CDC_Device_ReceiveByte(&cdc);
    if (byte < 0) return;
    if (byte >= '0' && byte <= '9') byte -= '0';
    else if (byte >= 'a' && byte <= 'f') byte -= 'a' - 10;
    else { editing = false; return; }
    uint8_t *p = &buffer.frame[received/2];
    if (received & 1) *p |= byte;
    else *p = byte << 4;
    if (++received == 2 * sizeof(buffer.frame)) {
        editing = false;
        if (!save_settings()) { reply("ERR\n"); return; }
        reply("OK\n");
        _delay_ms(80);
        USB_Disable();
        wdt_enable(WDTO_250MS);
        for (;;) {}
    }
}

ISR(USART1_RX_vect) {
    uint8_t byte = UDR1;
    uint8_t next = (head + 1) & 127;
    if (next != tail) {
        buffer.rx[head] = byte;
        head = next;
    }
}

void EVENT_USB_Device_ConfigurationChanged(void) {
    CDC_Device_ConfigureEndpoints(&cdc);
    step = dtr = maintenance = editing = false;
}

void EVENT_USB_Device_ControlRequest(void) {
    CDC_Device_ProcessControlRequest(&cdc);
}

void EVENT_CDC_Device_LineEncodingChanged(USB_ClassInfo_CDC_Device_t *usb) {
    CDC_LineEncoding_t line = usb->State.LineEncoding;
    uint32_t rate = line.BaudRateBPS;
    // 7O2 on three successive SET_LINE_CODING requests. No UART payload
    // (including firmware data) can accidentally trigger bridge DFU.
    maintenance = line.DataBits == 7 && line.ParityType == 1 && line.CharFormat == 2;
    if (!maintenance) editing = false;
    if (maintenance && rate == 57600) {
        step = 1;
        window = 1500;
    } else if (maintenance && step == 1 && rate == 38400) {
        step = 2;
    } else {
        if (maintenance && step == 2 && rate == 19200 && window && !pulse)
            dfu = true;
        if (maintenance && step == 2 && rate == 9600 && window && !pulse) {
            editing = greet = true;
            received = 0;
        }
        step = 0;
    }
    if (maintenance) {
        UCSR1B = 0;
        head = tail = 0;
        return;
    }
#if MODEL == 1
    if (rate == 1200) pulse = 120;
#endif
    if (rate < 500 || rate > 2000000) return;
    UCSR1B = 0;
    UCSR1A = _BV(U2X1);
    UBRR1 = (F_CPU / 8 + rate / 2) / rate - 1;
    UCSR1C = (line.DataBits == 7 ? 4 : 6) | (line.CharFormat == 2 ? 8 : 0)
             | (line.ParityType == 1 ? 48 : line.ParityType == 2 ? 32 : 0);
    head = tail = 0;
    UCSR1B = _BV(RXEN1) | _BV(TXEN1) | _BV(RXCIE1);
}

void EVENT_CDC_Device_ControLineStateChanged(USB_ClassInfo_CDC_Device_t *usb) {
    bool open = usb->State.ControlLineStates.HostToDevice & 1;
#if MODEL == 1
    if (open && !dtr && !maintenance && !pulse) pulse = 50;
#else
    if (!maintenance && open) PORTD &= ~_BV(PD7);
    else PORTD |= _BV(PD7);
#endif
    dtr = open;
}

static void tick(void) {
    if (window && !--window) step = 0;
#if MODEL == 1
    // PC6 drives the inverting ERASE stage. PC7 is open drain RESET.
    if (pulse > 60) PORTC &= ~_BV(PC6);
    else PORTC |= _BV(PC6);
    if (pulse && pulse <= 50) DDRC |= _BV(PC7);
    else DDRC &= ~_BV(PC7);
    if (pulse) --pulse;
#endif
}

int main(void) {
    MCUSR = 0;
    wdt_disable();
    clock_prescale_set(clock_div_1);
    load_settings();
    if (active == 2) device[16] = USE_INTERNAL_SERIAL;
#if MODEL == 1
    PORTC = _BV(PC6);
    DDRC = _BV(PC6);
#else
    PORTD = _BV(PD7);
    DDRD = _BV(PD7);
#endif
    TCCR0A = _BV(WGM01);
    OCR0A = 249;
    TCCR0B = _BV(CS01) | _BV(CS00);
    USB_Init(USB_OPT_REG_ENABLED | USB_OPT_AUTO_PLL);
    sei();
    for (;;) {
        if (TIFR0 & _BV(OCF0A)) {
            TIFR0 = _BV(OCF0A);
            tick();
        }
        USB_USBTask();
        if (dfu) {
            _delay_ms(15);
            cli();
            USB_Disable();
            UCSR1B = TCCR0B = 0;
            _delay_ms(250);
            // AVR indirect function pointers are word addresses.
            ((void (*)(void))0x1800)();
            for (;;) {}
        }
        if (USB_DeviceState != DEVICE_STATE_Configured || !cdc.State.LineEncoding.BaudRateBPS)
            continue;
        if (maintenance) {
            if (editing) edit_settings();
            continue;
        }
        if (UCSR1A & _BV(UDRE1)) {
            int16_t byte = CDC_Device_ReceiveByte(&cdc);
            if (byte >= 0) UDR1 = byte;
        }
        Endpoint_SelectEndpoint(0x83);
        if (head != tail && Endpoint_IsINReady()) {
            while (head != tail && Endpoint_IsReadWriteAllowed()) {
                Endpoint_Write_8(buffer.rx[tail]);
                tail = (tail + 1) & 127;
            }
            Endpoint_ClearIN();
        }
    }
}
