// Two alternating EEPROM slots. Publish by writing the generation tag last.
#include <avr/eeprom.h>
#include <util/crc16.h>

#define FIELD 62u
#define PAYLOAD (3 * FIELD)
#define SLOT(n) ((uint8_t *)((uint16_t)(n) << 8))
#define TAG 0xa5
static uint8_t active = 2;
static union {
    volatile uint8_t rx[128];
    uint8_t frame[PAYLOAD + 2];
} buffer;

static uint16_t checksum(const uint8_t *p, bool stored) {
    uint16_t crc = 0xffff;
    for (uint8_t i = 0; i < PAYLOAD; ++i)
        crc = _crc_ccitt_update(crc, stored ? eeprom_read_byte(p+i) : p[i]);
    return crc;
}

static bool valid(uint8_t n) {
    uint8_t *base = SLOT(n);
    return eeprom_read_byte(base+190) == TAG && eeprom_read_byte(base+189) == MODEL &&
        checksum(base, true) == eeprom_read_word((uint16_t *)(base+PAYLOAD));
}

static void load_settings(void) {
    if (valid(0)) active = 0;
    if (valid(1) && (active == 2 ||
        (uint8_t)(eeprom_read_byte(SLOT(1)+188) - eeprom_read_byte(SLOT(0)+188)) == 1))
        active = 1;
}

static bool save_settings(void) {
    uint8_t *data = buffer.frame;
    if (checksum(data, false) != (data[PAYLOAD] | ((uint16_t)data[PAYLOAD+1] << 8))) return false;
    for (uint8_t i = 0; i < PAYLOAD; i += FIELD)
        if (data[i] < 4 || data[i] > FIELD || (data[i] & 1) || data[i+1] != 3) return false;
    uint8_t dest = active == 0 ? 1 : 0;
    uint8_t *slot = SLOT(dest);
    uint8_t version = active == 2 ? 0 : eeprom_read_byte(SLOT(active)+188) + 1;
    eeprom_update_byte(slot+190, 0);
    eeprom_update_block(data, slot, PAYLOAD+2);
    eeprom_update_byte(slot+188, version);
    eeprom_update_byte(slot+189, MODEL);
    eeprom_update_byte(slot+190, TAG);
    return valid(dest);
}
