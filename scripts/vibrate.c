//! vibrate：通过 Linux evdev force feedback 驱动小米 Mix 3 振动马达。
//!
//! 用法：`vibrate [duration_ms] [strength_pct]`（默认 200ms、100%）
//! 构建：`gcc -O2 -o vibrate scripts/vibrate.c`
//!
//! 内核里该马达的 input 设备名随驱动变化（旧 `spmi_haptics`，新主线 `pmi8998_haptics`），
//! 优先按已知名称匹配，兜底按名称包含 `haptic` 匹配。

#include <fcntl.h>
#include <glob.h>
#include <linux/input.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <unistd.h>

static const char *KNOWN_NAMES[] = {
    "spmi_haptics",
    "pmi8998_haptics",
    NULL,
};

static int name_matches(const char *name) {
    for (int i = 0; KNOWN_NAMES[i]; i++) {
        if (strcmp(name, KNOWN_NAMES[i]) == 0) return 1;
    }
    return strstr(name, "haptic") != NULL;
}

static int find_device(char *out, size_t out_len) {
    glob_t g;
    if (glob("/sys/class/input/event*", 0, NULL, &g) != 0) return -1;

    int found = -1;
    for (size_t i = 0; i < g.gl_pathc; i++) {
        char path[512];
        snprintf(path, sizeof(path), "%s/device/name", g.gl_pathv[i]);
        FILE *f = fopen(path, "r");
        if (!f) continue;
        char line[64] = {0};
        if (!fgets(line, sizeof(line), f)) {
            fclose(f);
            continue;
        }
        fclose(f);
        line[strcspn(line, "\r\n")] = '\0';
        if (!name_matches(line)) continue;

        const char *base = strrchr(g.gl_pathv[i], '/');
        base = base ? base + 1 : g.gl_pathv[i];
        snprintf(out, out_len, "/dev/input/%s", base);
        found = 0;
        break;
    }
    globfree(&g);
    return found;
}

int main(int argc, char **argv) {
    int duration = 200;
    int strength = 100;
    if (argc > 1) {
        long d = strtol(argv[1], NULL, 10);
        if (d > 0) duration = (int)d;
    }
    if (argc > 2) {
        strength = (int)strtol(argv[2], NULL, 10);
    }
    if (strength > 100) strength = 100;
    if (strength < 0) strength = 0;
    if (duration > 65535) duration = 65535;
    if (duration < 1) duration = 1;

    char dev[256];
    if (find_device(dev, sizeof(dev)) != 0) {
        fprintf(stderr, "haptics input device not found\n");
        return 1;
    }

    int fd = open(dev, O_WRONLY);
    if (fd < 0) {
        perror("open vibrator device");
        return 1;
    }

    struct ff_effect effect;
    memset(&effect, 0, sizeof(effect));
    effect.type = FF_RUMBLE;
    effect.id = -1;
    effect.replay.length = (unsigned short)duration;
    unsigned short magnitude = (unsigned short)((unsigned int)strength * 0xFFFF / 100);
    effect.u.rumble.strong_magnitude = magnitude;
    effect.u.rumble.weak_magnitude = magnitude;
    if (ioctl(fd, EVIOCSFF, &effect) < 0) {
        perror("EVIOCSFF");
        close(fd);
        return 1;
    }

    struct input_event ev;
    memset(&ev, 0, sizeof(ev));
    ev.type = EV_FF;
    ev.code = effect.id;
    ev.value = 1;
    if (write(fd, &ev, sizeof(ev)) != (ssize_t)sizeof(ev)) {
        perror("write play");
        ioctl(fd, EVIOCRMFF, effect.id);
        close(fd);
        return 1;
    }

    usleep((duration + 50) * 1000);

    ev.value = 0;
    if (write(fd, &ev, sizeof(ev)) != (ssize_t)sizeof(ev)) {
        perror("write stop");
    }
    ioctl(fd, EVIOCRMFF, effect.id);
    close(fd);
    return 0;
}
