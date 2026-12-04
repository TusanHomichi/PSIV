/* psiv_oracle - headless deterministic Genesis behaviour oracle for PSIV.
 *
 * Hosts the Genesis Plus GX libretro core with no window, no audio device and
 * no wall clock: a tape of per-frame button states goes in, a CSV of named
 * 68000 work-RAM values comes out. Because nothing in the loop observes real
 * time, two runs of the same tape against the same core produce byte-identical
 * logs by construction rather than by careful configuration.
 *
 * Work-RAM byte order: Genesis Plus GX is built with -DLSB_FIRST, which stores
 * work_ram in host-native 16-bit word order. The 68000 core reads bytes as
 * READ_BYTE(base, addr) == base[addr^1] and words as *(uint16*)(base + addr)
 * (gpgx-src/core/macros.h, gpgx-src/core/m68k/m68kcpu.h:854-882). So a 68000
 * byte at address A lives at ram[A^1], and a word at even A is a plain
 * little-endian load. Getting this backwards silently corrupts every log line,
 * so oracle/verify.sh asserts it against a known value at runtime.
 */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "core_options.h"
#include "frame_dump.h"
#include "core_vdp.h"
#include "libretro.h"
#include "provenance.h"
#include "pc_trace.h"
#include "ram_patch.h"
#include "ram_dump.h"
#include "rng_trace.h"
#include "state_dump.h"
#include "tape.h"

/* The sources this host was built from: a SHA-256 over oracle/host/*.c and *.h,
 * passed in by oracle/build_host.py. `--build-id` prints it, which is how a
 * launcher refuses to run a stale host (oracle/host_binary.py); a hand-compiled
 * host without the define answers `unknown`, and is rebuilt as out of date. */
#ifndef PSIV_ORACLE_BUILD_ID
#define PSIV_ORACLE_BUILD_ID "unknown"
#endif

#define MAX_FIELDS 1024

/* ------------------------------------------------------------------ */
/* RAM map                                                            */
/* ------------------------------------------------------------------ */

struct field {
	char name[64];
	char group[32];
	uint32_t addr;   /* 68000 address, e.g. 0xFFFFEC28 */
	int size;        /* 1, 2 or 4 bytes */
	int is_signed;
	int hex;         /* render as hex in the log */
	int enabled;
};

static struct field g_fields[MAX_FIELDS];
static int g_nfields;

/* ------------------------------------------------------------------ */
/* Tape                                                               */
/* ------------------------------------------------------------------ */

/* ------------------------------------------------------------------ */
/* Core handle and callbacks                                          */
/* ------------------------------------------------------------------ */

static void *g_core;
static void (*rt_init)(void);
static void (*rt_deinit)(void);
static unsigned (*rt_api_version)(void);
static void (*rt_get_system_info)(struct retro_system_info *);
static void (*rt_get_system_av_info)(struct retro_system_av_info *);
static void (*rt_set_environment)(retro_environment_t);
static void (*rt_set_video_refresh)(retro_video_refresh_t);
static void (*rt_set_audio_sample)(retro_audio_sample_t);
static void (*rt_set_audio_sample_batch)(retro_audio_sample_batch_t);
static void (*rt_set_input_poll)(retro_input_poll_t);
static void (*rt_set_input_state)(retro_input_state_t);
static void (*rt_set_controller_port_device)(unsigned, unsigned);
static void (*rt_reset)(void);
static void (*rt_run)(void);
static int (*rt_load_game)(const struct retro_game_info *);
static void (*rt_unload_game)(void);
static void *(*rt_get_memory_data)(unsigned);
static size_t (*rt_get_memory_size)(unsigned);
static unsigned (*rt_get_region)(void);
static struct core_vdp g_vdp;
/* Optional frame-end CPU diagnostics. The pinned core's m68k_get_reg enum
 * has D0=0, D7=7, A7=15, PC=16 (core/m68k/m68k.h). */
static unsigned (*g_cpu_reg)(unsigned);

static char g_system_dir[1024];
static char g_save_dir[1024];
static int g_dump_options;

static int load_save_ram_file(const char *path, void *memory, size_t capacity)
{
	FILE *file;
	long length;
	size_t count;

	file = fopen(path, "rb");
	if (!file) {
		fprintf(stderr, "psiv_oracle: cannot open SRAM %s: %s\n", path,
		        strerror(errno));
		return -1;
	}
	if (fseek(file, 0, SEEK_END) != 0 || (length = ftell(file)) < 0 ||
	    fseek(file, 0, SEEK_SET) != 0) {
		fprintf(stderr, "psiv_oracle: cannot size SRAM %s\n", path);
		fclose(file);
		return -1;
	}
	if ((unsigned long)length > capacity) {
		fprintf(stderr, "psiv_oracle: SRAM %s is %ld bytes, max is %zu\n",
		        path, length, capacity);
		fclose(file);
		return -1;
	}
	count = (size_t)length;
	if (fread(memory, 1, count, file) != count) {
		fprintf(stderr, "psiv_oracle: cannot read SRAM %s\n", path);
		fclose(file);
		return -1;
	}
	if (fclose(file) != 0) {
		fprintf(stderr, "psiv_oracle: cannot read SRAM %s\n", path);
		return -1;
	}
	/* Genesis Plus GX initializes the unprovided tail to erased SRAM. Keep
	 * the same frontend contract for compact .srm fixtures. */
	if (count < capacity)
		memset((uint8_t *)memory + count, 0xFF, capacity - count);
	return 0;
}

static int environment_cb(unsigned cmd, void *data)
{
	switch (cmd) {
	case RETRO_ENVIRONMENT_GET_CAN_DUPE:
		*(int *)data = 1;
		return 1;

	case RETRO_ENVIRONMENT_GET_OVERSCAN:
		*(int *)data = 0;
		return 1;

	case RETRO_ENVIRONMENT_SET_PIXEL_FORMAT:
		return frame_dump_accept_pixel_format(
			*(const enum retro_pixel_format *)data);

	case RETRO_ENVIRONMENT_GET_SYSTEM_DIRECTORY:
		*(const char **)data = g_system_dir;
		return 1;

	case RETRO_ENVIRONMENT_GET_SAVE_DIRECTORY:
		*(const char **)data = g_save_dir;
		return 1;

	case RETRO_ENVIRONMENT_GET_LOG_INTERFACE:
		((struct retro_log_callback *)data)->log = core_options_log;
		return 1;

	case RETRO_ENVIRONMENT_GET_CORE_OPTIONS_VERSION:
		*(unsigned *)data = 2;
		return 1;

	case RETRO_ENVIRONMENT_GET_INPUT_BITMASKS:
		return 1; /* we answer RETRO_DEVICE_ID_JOYPAD_MASK queries */

	case RETRO_ENVIRONMENT_GET_INPUT_MAX_USERS:
		*(unsigned *)data = 2;
		return 1;

	case RETRO_ENVIRONMENT_GET_VARIABLE_UPDATE:
		*(int *)data = 0;
		return 1;

	case RETRO_ENVIRONMENT_GET_AUDIO_VIDEO_ENABLE:
		/* Bit 0 = video, bit 1 = audio. Both stay enabled so the core does
		 * exactly the work the hardware does; the video sink may capture it. */
		*(int *)data = 0x3;
		return 1;

	case RETRO_ENVIRONMENT_GET_VARIABLE: {
		struct retro_variable *var = data;
		/* NULL leaves the core on its compiled-in default. */
		var->value = core_options_pinned_value(var->key);
		return var->value ? 1 : 0;
	}

	case RETRO_ENVIRONMENT_SET_CORE_OPTIONS_V2:
		if (data)
			core_options_ingest_v2(
				((struct retro_core_options_v2 *)data)->definitions);
		return 1;

	case RETRO_ENVIRONMENT_SET_CORE_OPTIONS_V2_INTL:
		if (data) {
			struct retro_core_options_v2_intl *intl = data;
			if (intl->us)
				core_options_ingest_v2(intl->us->definitions);
		}
		return 1;

	case RETRO_ENVIRONMENT_SET_CORE_OPTIONS:
		if (data)
			core_options_ingest_v1(data);
		return 1;

	case RETRO_ENVIRONMENT_SET_CORE_OPTIONS_INTL:
		if (data)
			core_options_ingest_v1(
				((struct retro_core_options_intl *)data)->us);
		return 1;

	/* Accepted and ignored: presentation, notification and metadata hooks
	 * that cannot influence 68000-visible state. */
	case RETRO_ENVIRONMENT_SET_ROTATION:
	case RETRO_ENVIRONMENT_SET_MESSAGE:
	case RETRO_ENVIRONMENT_SET_MESSAGE_EXT:
	case RETRO_ENVIRONMENT_SET_PERFORMANCE_LEVEL:
	case RETRO_ENVIRONMENT_SET_INPUT_DESCRIPTORS:
	case RETRO_ENVIRONMENT_SET_VARIABLES:
	case RETRO_ENVIRONMENT_SET_SUPPORT_NO_GAME:
	case RETRO_ENVIRONMENT_SET_CONTROLLER_INFO:
	case RETRO_ENVIRONMENT_SET_MEMORY_MAPS:
	case RETRO_ENVIRONMENT_SET_GEOMETRY:
	case RETRO_ENVIRONMENT_SET_SYSTEM_AV_INFO:
	case RETRO_ENVIRONMENT_SET_SUBSYSTEM_INFO:
	case RETRO_ENVIRONMENT_SET_CORE_OPTIONS_DISPLAY:
	case RETRO_ENVIRONMENT_SET_CORE_OPTIONS_UPDATE_DISPLAY_CALLBACK:
		return 1;

	default:
		return 0;
	}
}

static void video_refresh_cb(const void *data, unsigned w, unsigned h,
                             size_t pitch)
{
	frame_dump_video_refresh(data, w, h, pitch);
}

static void audio_sample_cb(int16_t l, int16_t r) { (void)l; (void)r; }

static size_t audio_sample_batch_cb(const int16_t *data, size_t frames)
{
	(void)data;
	return frames;
}

static uint32_t g_cur_buttons;

static void input_poll_cb(void) {}

static int16_t input_state_cb(unsigned port, unsigned device, unsigned index,
                              unsigned id)
{
	int16_t mask = 0;
	(void)index;
	if (port != 0 || device != RETRO_DEVICE_JOYPAD)
		return 0;

	/* Genesis Plus GX maps libretro Y/B/A onto Mega Drive A/B/C. */
	if (g_cur_buttons & PAD_UP) mask |= 1 << RETRO_DEVICE_ID_JOYPAD_UP;
	if (g_cur_buttons & PAD_DOWN) mask |= 1 << RETRO_DEVICE_ID_JOYPAD_DOWN;
	if (g_cur_buttons & PAD_LEFT) mask |= 1 << RETRO_DEVICE_ID_JOYPAD_LEFT;
	if (g_cur_buttons & PAD_RIGHT) mask |= 1 << RETRO_DEVICE_ID_JOYPAD_RIGHT;
	if (g_cur_buttons & PAD_A) mask |= 1 << RETRO_DEVICE_ID_JOYPAD_Y;
	if (g_cur_buttons & PAD_B) mask |= 1 << RETRO_DEVICE_ID_JOYPAD_B;
	if (g_cur_buttons & PAD_C) mask |= 1 << RETRO_DEVICE_ID_JOYPAD_A;
	if (g_cur_buttons & PAD_START) mask |= 1 << RETRO_DEVICE_ID_JOYPAD_START;

	if (id == RETRO_DEVICE_ID_JOYPAD_MASK)
		return mask;
	if (id < 16)
		return (mask >> id) & 1;
	return 0;
}

/* ------------------------------------------------------------------ */
/* Work-RAM accessors                                                 */
/* ------------------------------------------------------------------ */

static const uint8_t *g_ram;
static size_t g_ram_size;

static uint32_t ram_u8(uint32_t addr)
{
	return g_ram[(addr & 0xFFFF) ^ 1];
}

static uint32_t ram_u16(uint32_t addr)
{
	uint32_t a = addr & 0xFFFE;
	return (uint32_t)g_ram[a] | ((uint32_t)g_ram[a + 1] << 8);
}

static uint32_t ram_u32(uint32_t addr)
{
	return (ram_u16(addr) << 16) | ram_u16(addr + 2);
}

static uint32_t ram_read(const struct field *f)
{
	switch (f->size) {
	case 1: return ram_u8(f->addr);
	case 2: return ram_u16(f->addr);
	default: return ram_u32(f->addr);
	}
}

static const struct field *find_field(const char *name)
{
	int i;

	for (i = 0; i < g_nfields; i++)
		if (strcmp(g_fields[i].name, name) == 0)
			return &g_fields[i];
	return NULL;
}

/* --rng-trace reads the seed and the counter straight from work RAM: the
 * core's records only carry the PC and the HV word (host/rng_trace.c). */
static uint32_t g_rng_seed_addr;
static uint32_t g_rng_frame_count_addr;

static int rng_trace_bind_ram(void)
{
	const struct field *seed = find_field("rng_seed");
	const struct field *count = find_field("main_frame_count");

	if (!seed || seed->size != 4 || !count || count->size != 2) {
		fprintf(stderr, "psiv_oracle: --rng-trace needs rng_seed (longword) "
		        "and main_frame_count (word) in the RAM map\n");
		return -1;
	}
	g_rng_seed_addr = seed->addr;
	g_rng_frame_count_addr = count->addr;
	return 0;
}

/* ------------------------------------------------------------------ */
/* Parsing helpers                                                    */
/* ------------------------------------------------------------------ */

static char *trim(char *s)
{
	char *e;
	while (*s == ' ' || *s == '\t' || *s == '\r' || *s == '\n')
		s++;
	e = s + strlen(s);
	while (e > s && (e[-1] == ' ' || e[-1] == '\t' || e[-1] == '\r' ||
	                 e[-1] == '\n'))
		*--e = 0;
	return s;
}

/* The RAM map is a flat line-oriented table so the C host and any future Lua
 * or Rust consumer can read the same file without a JSON dependency:
 *   name<TAB>address<TAB>size<TAB>group<TAB>flags
 * Address is hex with or without 0x/$; flags is "hex", "signed", or "-". */
static int load_ram_map(const char *path)
{
	FILE *f = fopen(path, "r");
	char line[512];
	int lineno = 0;

	if (!f) {
		fprintf(stderr, "psiv_oracle: cannot open ram map %s: %s\n", path,
		        strerror(errno));
		return -1;
	}

	while (fgets(line, sizeof line, f)) {
		char *p = trim(line), *tok, *save;
		struct field *fl;
		lineno++;
		if (!*p || *p == '#')
			continue;
		if (g_nfields >= MAX_FIELDS) {
			fprintf(stderr, "psiv_oracle: too many fields (max %d)\n",
			        MAX_FIELDS);
			fclose(f);
			return -1;
		}
		fl = &g_fields[g_nfields];
		memset(fl, 0, sizeof *fl);
		fl->enabled = 1;

		tok = strtok_r(p, "\t", &save);
		if (!tok) continue;
		snprintf(fl->name, sizeof fl->name, "%s", trim(tok));

		tok = strtok_r(NULL, "\t", &save);
		if (!tok) goto bad;
		{
			char *a = trim(tok);
			if (*a == '$') a++;
			else if (a[0] == '0' && (a[1] == 'x' || a[1] == 'X')) a += 2;
			fl->addr = (uint32_t)strtoul(a, NULL, 16);
		}

		tok = strtok_r(NULL, "\t", &save);
		if (!tok) goto bad;
		fl->size = atoi(trim(tok));
		if (fl->size != 1 && fl->size != 2 && fl->size != 4) goto bad;

		tok = strtok_r(NULL, "\t", &save);
		snprintf(fl->group, sizeof fl->group, "%s",
		         tok ? trim(tok) : "misc");

		tok = strtok_r(NULL, "\t", &save);
		if (tok) {
			char *fs = trim(tok);
			if (strstr(fs, "hex")) fl->hex = 1;
			if (strstr(fs, "signed")) fl->is_signed = 1;
		}

		g_nfields++;
		continue;
	bad:
		fprintf(stderr, "psiv_oracle: bad ram map line %d\n", lineno);
		fclose(f);
		return -1;
	}
	fclose(f);
	return 0;
}

static void enable_groups(const char *csv)
{
	int i;
	for (i = 0; i < g_nfields; i++)
		g_fields[i].enabled = 0;
	for (i = 0; i < g_nfields; i++) {
		const char *p = csv;
		size_t glen = strlen(g_fields[i].group);
		while (*p) {
			const char *comma = strchr(p, ',');
			size_t n = comma ? (size_t)(comma - p) : strlen(p);
			if (n == glen && strncmp(p, g_fields[i].group, n) == 0) {
				g_fields[i].enabled = 1;
				break;
			}
			if (!comma) break;
			p = comma + 1;
		}
	}
}

static void usage(void)
{
	fprintf(stderr,
	        "usage: psiv_oracle --core <so> --rom <md> --tape <tape> "
	        "[--map <map>] [--out <csv>]\n"
	        "                   [--groups a,b,c] [--dump-options] "
	        "[--probe-endian]\n"
		"                   [--dump-frames N1,N2,...] "
		"--dump-frames-dir <dir>\n"
		"                   [--ram-patch <frame>:<address>:<hex-bytes>]\n"
		"                   [--dump-ram <frame>:<path>]\n"
	        "                   [--dump-state <frame>:<path>]\n"
	        "                   [--rng-trace <path.csv>]\n"
	        "                   [--pc-trace <path.csv> --pc-watch <hex> ... "
	        "[--pc-trace-from <frame>]]\n"
	        "                   [--cpu-trace]\n"
	        "                   [--load-sram <path>]\n"
	        "                   [--build-id]\n");
}

int main(int argc, char **argv)
{
	const char *core_path = NULL, *rom_path = NULL, *tape_path = NULL;
	const char *map_path = NULL, *out_path = NULL, *groups = NULL;
	const char *dump_frames = NULL, *dump_frames_dir = NULL;
	const char *load_sram_path = NULL;
	const char *rng_trace_path = NULL;
	const char *pc_trace_path = NULL;
	int probe_endian = 0, cpu_trace = 0;
	FILE *out = stdout;
	struct retro_system_info sysinfo;
	struct retro_system_av_info av_info;
	struct retro_game_info game;
	uint8_t *rom = NULL;
	size_t rom_size = 0;
	long rom_length;
	FILE *rf;
	int i, step, frame_dump_status;
	uint64_t frame = 0;

	/* Answered before anything is required or loaded: the launcher that asks a
	 * binary what it was built from is asking about the binary, not about a
	 * run, and has no core or ROM to give it. */
	for (i = 1; i < argc; i++)
		if (!strcmp(argv[i], "--build-id")) {
			printf("%s\n", PSIV_ORACLE_BUILD_ID);
			return 0;
		}

	for (i = 1; i < argc; i++) {
		if (!strcmp(argv[i], "--core") && i + 1 < argc) core_path = argv[++i];
		else if (!strcmp(argv[i], "--rom") && i + 1 < argc) rom_path = argv[++i];
		else if (!strcmp(argv[i], "--tape") && i + 1 < argc) tape_path = argv[++i];
		else if (!strcmp(argv[i], "--map") && i + 1 < argc) map_path = argv[++i];
		else if (!strcmp(argv[i], "--out") && i + 1 < argc) out_path = argv[++i];
		else if (!strcmp(argv[i], "--groups") && i + 1 < argc) groups = argv[++i];
		else if (!strcmp(argv[i], "--dump-options")) g_dump_options = 1;
		else if (!strcmp(argv[i], "--dump-frames") && i + 1 < argc)
			dump_frames = argv[++i];
		else if (!strcmp(argv[i], "--dump-frames-dir") && i + 1 < argc)
			dump_frames_dir = argv[++i];
		else if (!strcmp(argv[i], "--ram-patch") && i + 1 < argc) {
			if (ram_patch_add_spec(argv[++i]) != 0) {
				fprintf(stderr, "psiv_oracle: %s\n", ram_patch_error());
				return 2;
			}
		}
		else if (!strcmp(argv[i], "--dump-ram") && i + 1 < argc) {
			if (ram_dump_add_spec(argv[++i]) != 0) {
				fprintf(stderr, "psiv_oracle: %s\n", ram_dump_error());
				return 2;
			}
		}
		else if (!strcmp(argv[i], "--dump-state") && i + 1 < argc) {
			if (state_dump_add_spec(argv[++i]) != 0) {
				fprintf(stderr, "psiv_oracle: %s\n", state_dump_error());
				return 2;
			}
		}
		else if (!strcmp(argv[i], "--load-sram") && i + 1 < argc)
			load_sram_path = argv[++i];
		else if (!strcmp(argv[i], "--rng-trace") && i + 1 < argc)
			rng_trace_path = argv[++i];
		else if (!strcmp(argv[i], "--pc-trace") && i + 1 < argc) {
			if (pc_trace_path) {
				fprintf(stderr, "psiv_oracle: duplicate --pc-trace\n");
				return 2;
			}
			pc_trace_path = argv[++i];
		}
		else if (!strcmp(argv[i], "--pc-watch") && i + 1 < argc) {
			if (pc_trace_add_watch(argv[++i]) != 0) {
				fprintf(stderr, "psiv_oracle: %s\n", pc_trace_error());
				return 2;
			}
		}
		else if (!strcmp(argv[i], "--pc-trace-from") && i + 1 < argc) {
			if (pc_trace_set_from(argv[++i]) != 0) {
				fprintf(stderr, "psiv_oracle: %s\n", pc_trace_error());
				return 2;
			}
		}
		else if (!strcmp(argv[i], "--probe-endian")) probe_endian = 1;
		else if (!strcmp(argv[i], "--cpu-trace")) cpu_trace = 1;
		else { usage(); return 2; }
	}
	if (pc_trace_validate(pc_trace_path) != 0) {
		fprintf(stderr, "psiv_oracle: %s\n", pc_trace_error());
		return 2;
	}
	if (pc_trace_path && (g_dump_options || probe_endian)) {
		fprintf(stderr, "psiv_oracle: --pc-trace requires a tape run, "
		        "not --dump-options or --probe-endian\n");
		return 2;
	}
	if ((dump_frames && !dump_frames_dir) ||
	    (!dump_frames && dump_frames_dir)) {
		fprintf(stderr, "psiv_oracle: --dump-frames and --dump-frames-dir "
		        "must be used together\n");
		return 2;
	}
	if (dump_frames && frame_dump_set_frames(dump_frames) != 0) {
		fprintf(stderr, "psiv_oracle: %s\n", frame_dump_error());
		return 2;
	}
	if (dump_frames_dir && frame_dump_set_directory(dump_frames_dir) != 0) {
		fprintf(stderr, "psiv_oracle: %s\n", frame_dump_error());
		return 2;
	}

	if (!core_path || !rom_path ||
	    (!tape_path && !g_dump_options && !probe_endian)) {
		usage();
		return 2;
	}

	snprintf(g_system_dir, sizeof g_system_dir, ".");
	snprintf(g_save_dir, sizeof g_save_dir, ".");

	g_core = dlopen(core_path, RTLD_LAZY | RTLD_LOCAL);
	if (!g_core) {
		fprintf(stderr, "psiv_oracle: dlopen %s: %s\n", core_path, dlerror());
		return 1;
	}

#define SYM(var, name)                                                        \
	do {                                                                      \
		*(void **)(&var) = dlsym(g_core, name);                               \
		if (!var) {                                                           \
			fprintf(stderr, "psiv_oracle: missing symbol %s\n", name);        \
			return 1;                                                         \
		}                                                                     \
	} while (0)

	SYM(rt_api_version, "retro_api_version");
	SYM(rt_init, "retro_init");
	SYM(rt_deinit, "retro_deinit");
	SYM(rt_get_system_info, "retro_get_system_info");
	SYM(rt_get_system_av_info, "retro_get_system_av_info");
	SYM(rt_set_environment, "retro_set_environment");
	SYM(rt_set_video_refresh, "retro_set_video_refresh");
	SYM(rt_set_audio_sample, "retro_set_audio_sample");
	SYM(rt_set_audio_sample_batch, "retro_set_audio_sample_batch");
	SYM(rt_set_input_poll, "retro_set_input_poll");
	SYM(rt_set_input_state, "retro_set_input_state");
	SYM(rt_set_controller_port_device, "retro_set_controller_port_device");
	SYM(rt_reset, "retro_reset");
	SYM(rt_run, "retro_run");
	SYM(rt_load_game, "retro_load_game");
	SYM(rt_unload_game, "retro_unload_game");
	SYM(rt_get_memory_data, "retro_get_memory_data");
	SYM(rt_get_memory_size, "retro_get_memory_size");
	SYM(rt_get_region, "retro_get_region");
#undef SYM

	if (rt_api_version() != RETRO_API_VERSION) {
		fprintf(stderr, "psiv_oracle: core reports libretro API %u, expected "
		        "%u\n", rt_api_version(), RETRO_API_VERSION);
		return 1;
	}

	rt_get_system_info(&sysinfo);

	/* Before set_environment: the core declares its options from inside that
	 * call, and --dump-options prints them as they are recorded. */
	core_options_dump(g_dump_options);
	rt_set_environment(environment_cb);
	rt_set_video_refresh(video_refresh_cb);
	rt_set_audio_sample(audio_sample_cb);
	rt_set_audio_sample_batch(audio_sample_batch_cb);
	rt_set_input_poll(input_poll_cb);
	rt_set_input_state(input_state_cb);

	/* set_environment above already fired the option declaration, so the
	 * pinned set can be checked before a single frame is emulated. */
	if (core_options_validate() != 0)
		return 1;

	if (g_dump_options) {
		printf("core\t%s\t%s\n", sysinfo.library_name, sysinfo.library_version);
		return 0;
	}

	rt_init();

	rf = fopen(rom_path, "rb");
	if (!rf) {
		fprintf(stderr, "psiv_oracle: cannot open rom %s: %s\n", rom_path,
		        strerror(errno));
		return 1;
	}
	if (fseek(rf, 0, SEEK_END) != 0 || (rom_length = ftell(rf)) <= 0 ||
	    fseek(rf, 0, SEEK_SET) != 0) {
		fprintf(stderr, "psiv_oracle: cannot size rom %s\n", rom_path);
		fclose(rf);
		return 1;
	}
	rom_size = (size_t)rom_length;
	rom = malloc(rom_size);
	if (!rom || fread(rom, 1, rom_size, rf) != rom_size) {
		fprintf(stderr, "psiv_oracle: cannot read rom\n");
		free(rom);
		fclose(rf);
		return 1;
	}
	fclose(rf);

	memset(&game, 0, sizeof game);
	game.path = rom_path;
	game.data = rom;
	game.size = rom_size;

	if (!rt_load_game(&game)) {
		fprintf(stderr, "psiv_oracle: core refused the rom\n");
		return 1;
	}
	if (state_dump_enabled() &&
	    core_vdp_bind((void *)(uintptr_t)rt_run, &g_vdp) != 0) {
		fprintf(stderr, "psiv_oracle: %s\n", core_vdp_error());
		return 1;
	}
	if (load_sram_path) {
		void *sram = rt_get_memory_data(RETRO_MEMORY_SAVE_RAM);
		size_t sram_size = rt_get_memory_size(RETRO_MEMORY_SAVE_RAM);
		if (!sram || sram_size == 0 ||
		    load_save_ram_file(load_sram_path, sram, sram_size) != 0)
			return 1;
		fprintf(stderr, "psiv_oracle: loaded SRAM %s (%zu-byte core buffer)\n",
		        load_sram_path, sram_size);
	}
	rt_get_system_av_info(&av_info);
	if (frame_dump_set_geometry(av_info.geometry.base_width,
	                            av_info.geometry.base_height) != 0) {
		fprintf(stderr, "psiv_oracle: %s\n", frame_dump_error());
		return 1;
	}
	if (frame_dump_enabled())
		fprintf(stderr,
		        "psiv_oracle: video capture pixel_format=%s av_base=%ux%u "
		        "target=320x224 max=%ux%u\n",
		        frame_dump_pixel_format_name(
				frame_dump_negotiated_pixel_format()),
		        av_info.geometry.base_width, av_info.geometry.base_height,
		        av_info.geometry.max_width, av_info.geometry.max_height);

	rt_set_controller_port_device(0, RETRO_DEVICE_JOYPAD);
	rt_set_controller_port_device(1, RETRO_DEVICE_JOYPAD);

	g_ram = rt_get_memory_data(RETRO_MEMORY_SYSTEM_RAM);
	g_ram_size = rt_get_memory_size(RETRO_MEMORY_SYSTEM_RAM);
	if (!g_ram || g_ram_size < 0x10000) {
		fprintf(stderr, "psiv_oracle: system ram unavailable (size %zu)\n",
		        g_ram_size);
		return 1;
	}
	if (cpu_trace) {
		uintptr_t address;
		if (core_symbol_bind((void *)(uintptr_t)rt_run, "m68k_get_reg", &address) != 0) {
			fprintf(stderr, "psiv_oracle: %s\n", core_vdp_error());
			return 1;
		}
		g_cpu_reg = (unsigned (*)(unsigned))address;
	}

	/* Endianness probe: run far enough for the game to have written its
	 * signature string to PS4_String ($FFFFF000), then print it under the
	 * byte accessor. A correct accessor spells the string in order. */
	if (probe_endian) {
		uint32_t a;
		size_t nz = 0;
		for (i = 0; i < 900; i++)
			rt_run();
		for (a = 0; a < 0x10000; a++)
			if (g_ram[a])
				nz++;
		printf("work_ram nonzero bytes after 900 frames: %zu / 65536\n", nz);
		printf("Map_Chunk_Addr ($FFFFEC2C) as long: %08X\n", ram_u32(0xFFFFEC2C));
		printf("Field_Map_Index ($FFFFEC28) as word: %04X\n", ram_u16(0xFFFFEC28));
		printf("PS4_String bytes at $FFFFF000: ");
		for (a = 0xFFFFF000; a < 0xFFFFF012; a++) {
			uint32_t c = ram_u8(a);
			printf("%c", (c >= 32 && c < 127) ? (char)c : '.');
		}
		printf("\nraw array order:               ");
		for (a = 0; a < 0x12; a++) {
			uint32_t c = g_ram[0xF000 + a];
			printf("%c", (c >= 32 && c < 127) ? (char)c : '.');
		}
		printf("\n");
		rt_unload_game();
		rt_deinit();
		return 0;
	}

	if (load_ram_map(map_path ? map_path : "oracle/ram_map.tsv") != 0)
		return 1;
	if (groups)
		enable_groups(groups);
	if (rng_trace_path) {
		if (rng_trace_bind_ram() != 0)
			return 2;
		if (rng_trace_begin(g_core, rng_trace_path) != 0) {
			fprintf(stderr, "psiv_oracle: %s\n", rng_trace_error());
			return 2;
		}
	}
	if (psiv_tape_load(tape_path) != 0) {
		fprintf(stderr, "psiv_oracle: %s\n", psiv_tape_error());
		return 1;
	}
	if (ram_patch_validate_total(psiv_tape_total_frames()) != 0) {
		fprintf(stderr, "psiv_oracle: %s\n", ram_patch_error());
		return 2;
	}
	if (ram_dump_validate_total(psiv_tape_total_frames()) != 0) {
		fprintf(stderr, "psiv_oracle: %s\n", ram_dump_error());
		return 2;
	}
	if (state_dump_validate_total(psiv_tape_total_frames()) != 0) {
		fprintf(stderr, "psiv_oracle: %s\n", state_dump_error());
		return 2;
	}
	if (pc_trace_path &&
	    (pc_trace_validate_total(psiv_tape_total_frames()) != 0 ||
	     pc_trace_begin(g_core, pc_trace_path) != 0)) {
		fprintf(stderr, "psiv_oracle: %s\n", pc_trace_error());
		return 2;
	}

	if (out_path) {
		out = fopen(out_path, "w");
		if (!out) {
			fprintf(stderr, "psiv_oracle: cannot write %s: %s\n", out_path,
			        strerror(errno));
			return 1;
		}
	}

	/* Header carries the provenance needed to reproduce the run. Every input
	 * is named by its basename, so two runs that differ only in their
	 * directories - where the ROM or the tape happens to sit, where this run
	 * wrote - produce identical files and can be pinned by sha256
	 * (oracle/host/provenance.h). What identifies the ROM is its size, which
	 * the line carries, not the path it was read from. */
	fprintf(out, "# core=%s %s region=%s\n", sysinfo.library_name,
	        sysinfo.library_version,
	        rt_get_region() == RETRO_REGION_PAL ? "PAL" : "NTSC");
	fprintf(out, "# rom=%s size=%zu\n", path_basename(rom_path), rom_size);
	fprintf(out, "# tape=%s steps=%d frames=%llu\n", path_basename(tape_path),
	        psiv_tape_count(), (unsigned long long)psiv_tape_total_frames());
	if (rng_trace_enabled())
		fprintf(out, "# rng-trace=%s\n", path_basename(rng_trace_path));
	if (pc_trace_enabled())
		fprintf(out, "# pc-trace=%s\n", path_basename(pc_trace_path));
	fprintf(out, "frame,mark,buttons");
	if (cpu_trace) {
		fprintf(out, ",cpu_pc,cpu_sp,cpu_d0,cpu_d7");
		for (i = 0; i < 32; i++) fprintf(out, ",stack%02d", i);
	}
	for (i = 0; i < g_nfields; i++)
		if (g_fields[i].enabled)
			fprintf(out, ",%s", g_fields[i].name);
	fprintf(out, "\n");

	for (step = 0; step < psiv_tape_count(); step++) {
		const struct psiv_tape_step *tape_step = psiv_tape_step_at(step);
		uint32_t k;
		g_cur_buttons = tape_step->buttons;
		for (k = 0; k < tape_step->frames; k++) {
			char btn[16];
			int n = 0;
			uint32_t seed_before = 0, count_before = 0;

			ram_patch_apply(frame + 1, (uint8_t *)g_ram, g_ram_size);
			if (rng_trace_enabled()) {
				seed_before = ram_u32(g_rng_seed_addr);
				count_before = ram_u16(g_rng_frame_count_addr);
			}
			frame_dump_begin_frame(frame + 1);
			pc_trace_prepare_frame(frame + 1);
			rt_run();
			frame++;
			if (pc_trace_frame(frame) != 0) {
				fprintf(stderr, "psiv_oracle: %s\n", pc_trace_error());
				pc_trace_finish();
				return 1;
			}
			if (rng_trace_enabled() &&
			    rng_trace_frame(frame, seed_before, count_before,
			                    ram_u32(g_rng_seed_addr),
			                    ram_u16(g_rng_frame_count_addr)) != 0) {
				fprintf(stderr, "psiv_oracle: %s\n", rng_trace_error());
				return 1;
			}
			if (frame_dump_failed()) {
				fprintf(stderr, "psiv_oracle: %s\n", frame_dump_error());
				return 1;
			}

			if (ram_dump_write(frame, g_ram) != 0) {
				fprintf(stderr, "psiv_oracle: %s\n", ram_dump_error());
				return 1;
			}
			if (state_dump_write(frame, g_ram,
			                     state_dump_enabled() ? &g_vdp : NULL) != 0) {
				fprintf(stderr, "psiv_oracle: %s\n", state_dump_error());
				return 1;
			}

			if (g_cur_buttons & PAD_UP) btn[n++] = 'U';
			if (g_cur_buttons & PAD_DOWN) btn[n++] = 'D';
			if (g_cur_buttons & PAD_LEFT) btn[n++] = 'L';
			if (g_cur_buttons & PAD_RIGHT) btn[n++] = 'R';
			if (g_cur_buttons & PAD_A) btn[n++] = 'A';
			if (g_cur_buttons & PAD_B) btn[n++] = 'B';
			if (g_cur_buttons & PAD_C) btn[n++] = 'C';
			if (g_cur_buttons & PAD_START) btn[n++] = 'S';
			if (n == 0) btn[n++] = '.';
			btn[n] = 0;

			fprintf(out, "%llu,%s,%s", (unsigned long long)frame,
			        (k == 0) ? tape_step->mark : "", btn);
			if (cpu_trace) {
				uint32_t sp = g_cpu_reg(15);
				fprintf(out, ",%06X,%08X,%08X,%08X", g_cpu_reg(16), sp,
				        g_cpu_reg(0), g_cpu_reg(7));
				for (i = 0; i < 32; i++) {
					uint64_t address = (uint64_t)sp + (unsigned)i * 4;
					fprintf(out, ",%08X", address >= 0xFFFF0000u && address <= 0xFFFFFFFCu
					        ? ram_u32((uint32_t)address) : 0);
				}
			}

			for (i = 0; i < g_nfields; i++) {
				uint32_t v;
				if (!g_fields[i].enabled)
					continue;
				v = ram_read(&g_fields[i]);
				if (g_fields[i].hex) {
					fprintf(out, ",%0*X", g_fields[i].size * 2, v);
				} else if (g_fields[i].is_signed) {
					int32_t s = (g_fields[i].size == 2)
						? (int32_t)(int16_t)v
						: (g_fields[i].size == 1)
							? (int32_t)(int8_t)v
							: (int32_t)v;
					fprintf(out, ",%d", s);
				} else {
					fprintf(out, ",%u", v);
				}
			}
			fprintf(out, "\n");
		}
	}
	if (ram_patch_finish() != 0) {
		fprintf(stderr, "psiv_oracle: %s\n", ram_patch_error());
		return 1;
	}

	frame_dump_status = frame_dump_finish();
	if (frame_dump_status != 0)
		fprintf(stderr, "psiv_oracle: %s\n", frame_dump_error());
	if (rng_trace_enabled() && rng_trace_finish() != 0) {
		fprintf(stderr, "psiv_oracle: %s\n", rng_trace_error());
		frame_dump_status = 1;
	}
	if (pc_trace_enabled() && pc_trace_finish() != 0) {
		fprintf(stderr, "psiv_oracle: %s\n", pc_trace_error());
		frame_dump_status = 1;
	}
	if (out != stdout)
		fclose(out);
	rt_unload_game();
	rt_deinit();
	free(rom);
	frame_dump_shutdown();
	return frame_dump_status != 0;
}
