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

void setup() {
    digitalWrite(2, HIGH);
    pinMode(2, OUTPUT);
    Serial.begin(38400);
}

void loop() {
    for (const auto& pulse : pulses) {
        digitalWrite(2, LOW);
        Serial.println("LED ON");
        delay(pulse.on_ms);
        digitalWrite(2, HIGH);
        Serial.println("LED OFF");
        delay(pulse.off_ms);
    }
}
