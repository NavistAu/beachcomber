// moon.c: the moon's age and phase for a Unix time, as a beachcomber plugin.
// _.plugin('moon', 'phase', 1765190000)  ->  {"age": 14.42, "phase": 4}
#include <stdio.h>

#define SYNODIC 29.530588853      /* days from new moon to new moon */
#define NEW_MOON 947182440.0      /* a known new moon: 2000-01-06 18:14 UTC */

static char out[64];

const char *phase(const char *input) {
    double t;                                    /* input is a JSON array: [1765190000] */
    if (sscanf(input, "[%lf", &t) != 1) return NULL;
    double days = (t - NEW_MOON) / 86400.0;
    double age = days - (long)(days / SYNODIC) * SYNODIC;
    if (age < 0) age += SYNODIC;
    int eighth = (int)(age / SYNODIC * 8 + 0.5) % 8;   /* 0 new, 4 full */
    snprintf(out, sizeof out, "{\"age\": %.2f, \"phase\": %d}", age, eighth);
    return out;
}
