/* Stands in for the worker in ./host-macos. HERE is the folder of the test, and HOW is `good`, `broken` (ends at once) or
   `deaf` (never hears from its server). */
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

/* ./host-on-a-real-mac has the real places. */
#ifndef PROGRAM
#define PROGRAM HERE "/helpers/swarm-worker"
#define STATE HERE "/state"
#endif

static volatile sig_atomic_t ends;
static void on(int signal) { (void)signal; ends = 1; }

static void put(const char *folder, const char *name, const char *text) {
  char path[1024];
  snprintf(path, sizeof path, "%s/%s", folder, name);
  int file = open(path, O_CREAT | O_TRUNC | O_WRONLY, 0600);
  if (file < 0) { perror(path); _exit(1); }
  write(file, text, strlen(text));
  close(file);
}

/* swarm-worker --state-dir <folder> join <server> ... */
static int join(char **words) {
  char code[100] = "", settings[1024];
  printf("Code: ");
  if (!fgets(code, sizeof code, stdin) || strcmp(code, "right\n")) { puts("The server doesn't know this code."); return 1; }
  snprintf(settings, sizeof settings, "{\"server\":\"%s/\",\"host_id\":\"host-1\"}", words[4]);
  put(words[2], "settings.json", settings);
  put(words[2], "key", "secret");
  puts("This computer has joined.");
  return 0;
}

/* swarm-worker server-version <server> ... The server has the version in HERE/server-version, or the same one. */
static int server_version(void) {
  char code[100] = "", version[100] = VERSION "\n";
  if (!fgets(code, sizeof code, stdin) || strcmp(code, "right\n")) { fputs("The server doesn't know this code.\n", stderr); return 1; }
  FILE *file = fopen(HERE "/server-version", "r");
  if (file) {
    if (!fgets(version, sizeof version, file)) version[0] = 0;
    fclose(file);
  }
  fputs(version, stdout);
  return 0;
}

/* Whether macOS keeps the program in the fixed place out of the network. HERE/elsewhere: the server isn't in a local one. */
static int kept_out(const char *program) {
  return !strcmp(program, PROGRAM) && !access(HERE "/asks", F_OK) && access(HERE "/allowed", F_OK) &&
         access(HERE "/elsewhere", F_OK);
}

/* swarm-worker try-server <server> ... */
static int try_server(const char *program) {
  if (!access(HERE "/server-away", F_OK)) { puts("no answer: refused"); return 1; }
  if (kept_out(program)) { puts("kept out"); fflush(stdout); }
  while (kept_out(program)) usleep(100000);
  puts("reached");
  return 0;
}

int main(int count, char **words) {
  if (count > 1 && !strcmp(words[1], "--version")) { puts("swarm-worker " VERSION); return 0; }
  if (count > 1 && !strcmp(words[1], "server-version")) return server_version();
  if (count > 4 && !strcmp(words[3], "join")) return join(words);
  if (count > 2 && !strcmp(words[1], "try-server")) return try_server(words[0]);
  signal(SIGTERM, on);
  fprintf(stderr, "worker " VERSION " starts\n");
  if (!strcmp(HOW, "broken")) { fprintf(stderr, "worker " VERSION " is broken\n"); return 1; }
  int online = 0;
  while (!ends) {
    if (kept_out(words[0])) {
      if (!online++) fprintf(stderr, "offline, connecting again error=\"No route to host (os error 65)\"\n");
    } else if (strcmp(HOW, "deaf") && access(HERE "/server-away", F_OK)) {
      if (!online++) fprintf(stderr, "host-1 is online now\n");
      put(STATE, "last-answer", "");
    }
    usleep(200000);
  }
  /* The real one saves people's logins first. */
  sleep(2);
  fprintf(stderr, "worker " VERSION " has ended\n");
  return 0;
}
