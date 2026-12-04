#include <Arduino.h>

struct Pulse {
    unsigned long on_ms;
    unsigned long off_ms;
};

// Match the shared Rust fixture in test-firmware/pattern.rs.
constexpr Pulse pulses[] = {
    {150, 200}, {150, 200}, {150, 600},
    {600, 200}, {600, 200}, {600, 1000},
};

static uint32_t next_line = 0;
static uint32_t sequence = 0;

static void prefix() {
    Serial.printf("[%lu] ", static_cast<unsigned long>(next_line++));
}

static void message(const char* text) {
    prefix();
    Serial.println(text);
}

void setup() {
    digitalWrite(2, HIGH);
    pinMode(2, OUTPUT);
    Serial.begin(38400);
    message("FFF START");
}

static void status() {
    prefix();
    Serial.printf("FFF STATUS seq=%08lX\r\n", static_cast<unsigned long>(sequence++));
}

void loop() {
    for (const auto& pulse : pulses) {
        digitalWrite(2, LOW);
        message("LED ON");
        status();
        delay(pulse.on_ms);
        digitalWrite(2, HIGH);
        message("LED OFF");
        status();
        delay(pulse.off_ms);
    }
}
