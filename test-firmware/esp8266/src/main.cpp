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
constexpr size_t pulse_count = sizeof(pulses) / sizeof(pulses[0]);
constexpr uint32_t sample_interval_ms = 250;
constexpr int sine[] = {
    0, 20, 38, 56, 71, 83, 92, 98, 100, 98, 92, 83, 71, 56, 38, 20,
    0, -20, -38, -56, -71, -83, -92, -98, -100, -98, -92, -83, -71, -56, -38, -20,
};
constexpr size_t phase_count = sizeof(sine) / sizeof(sine[0]);

static uint32_t next_line = 0;
static uint32_t sequence = 0;
static size_t blink_step = 0;
static uint32_t next_blink = 0;
static size_t command_matched = 0;
static uint32_t random_state = 0;
static size_t phase = 0;
static uint32_t next_sample = 0;
static int drift = 0;
static int sensor = 35 * 4;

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
    next_blink = millis();
}

static void read_commands(uint32_t now) {
    constexpr char command[] = "plotter";
    constexpr size_t length = sizeof(command) - 1;
    while (Serial.available()) {
        const int byte = Serial.read();
        if (byte == '\r' || byte == '\n') {
            if (command_matched == length && random_state == 0) {
                random_state = now | 0x80000000u;
                next_sample = now;
            }
            command_matched = 0;
        } else if (command_matched < length && byte == command[command_matched]) {
            ++command_matched;
        } else {
            command_matched = length + 1;
        }
    }
}

static void sample() {
    random_state ^= random_state << 13;
    random_state ^= random_state >> 17;
    random_state ^= random_state << 5;
    const int slow_noise = static_cast<uint8_t>(random_state) % 17 - 8;
    const int fast_noise = static_cast<uint8_t>(random_state >> 8) % 121 - 60;
    drift = constrain(31 * drift / 32 + 4 * slow_noise, -320, 320);
    sensor = (3 * sensor + 4 * (35 + fast_noise)) / 4;
    Serial.printf("sin:%d cos:%d drift:%d sensor:%d\r\n", sine[phase],
                  sine[(phase + phase_count / 4) % phase_count], drift / 4, sensor / 4);
    phase = (phase + 1) % phase_count;
}

void loop() {
    const uint32_t now = millis();
    read_commands(now);
    if (static_cast<int32_t>(now - next_blink) >= 0) {
        const Pulse& pulse = pulses[blink_step / 2];
        const bool on = blink_step % 2 == 0;
        blink_step = (blink_step + 1) % (2 * pulse_count);
        next_blink = now + (on ? pulse.on_ms : pulse.off_ms);
        digitalWrite(2, on ? LOW : HIGH);
        if (random_state == 0) {
            message(on ? "LED ON" : "LED OFF");
            prefix();
            Serial.printf("FFF STATUS seq=%08lX\r\n", static_cast<unsigned long>(sequence++));
        }
    }
    if (random_state != 0 && static_cast<int32_t>(now - next_sample) >= 0) {
        next_sample = now + sample_interval_ms;
        sample();
    }
    yield();
}
