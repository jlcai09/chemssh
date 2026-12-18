/* Linux Bash 5.2 / Readline 8.2 loadable builtin. Build with -z now -z
 * nodelete: unresolved host symbols must fail at load time, and a later
 * Readline hook may retain our callback after `enable -d`. No Bash headers or
 * direct linking to a second copy of Readline are needed. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

/* Bash's loadable builtin ABI (command.h, builtins.h). */
typedef struct word_desc {
    char *word;
    int flags;
} WORD_DESC;
typedef struct word_list {
    struct word_list *next;
    WORD_DESC *word;
} WORD_LIST;
struct builtin {
    char *name;
    int (*function)(WORD_LIST *);
    int flags;
    char **long_doc;
    const char *short_doc;
    char *handle;
};

/* Bash 5.2 variables.h; only attributes are read. */
typedef struct variable {
    char *name, *value, *exportstr;
    struct variable *(*dynamic_value)(struct variable *);
    struct variable *(*assign_func)(struct variable *, char *, intmax_t, char *);
    int attributes, context;
} SHELL_VAR;

extern char *dist_version;
extern int interactive_shell, interactive, executing, executing_builtin;
extern int parse_and_execute_level, current_command_line_count, subshell_environment;
extern int last_command_exit_value, running_trap, restricted;
extern int cdable_vars, cdspelling, promptvars, posixly_correct;
extern int get_current_prompt_level(void);
extern char *get_string_value(const char *);
extern SHELL_VAR *find_variable_noref(const char *);
extern int cd_builtin(WORD_LIST *);
extern struct builtin *builtin_address_internal(const char *, int);
extern WORD_LIST *loptend, *lcurrent;
extern char *list_optarg;
extern int list_optflags, list_optopt, list_opttype;
extern char *decode_prompt_string(char *);

extern int rl_gnu_readline_p, rl_readline_version, rl_end, rl_done, rl_pending_input;
extern unsigned long rl_readline_state;
extern FILE *rl_instream, *rl_outstream;
extern char *rl_prompt, *rl_display_prompt;
extern int (*rl_event_hook)(void);
extern int rl_pending_signal(void);
extern char *rl_get_termcap(const char *);
extern int rl_clear_visible_line(void);
extern int rl_set_prompt(const char *);
extern int rl_forced_update_display(void);

/* Readline 8.2 readline.h: reject all states except the normal top-level read
 * and its passive tty/vi bookkeeping. This excludes search, completion,
 * paste, macros and partially typed key sequences. */
#define RL_STATE_INITIALIZED  0x0000002UL
#define RL_STATE_TERMPREPPED  0x0000004UL
#define RL_STATE_READCMD     0x0000008UL
#define RL_STATE_TTYCSAVED    0x0040000UL
#define RL_STATE_VICMDONCE    0x0400000UL
#define MAX_ID_LENGTH 16

#define ATTR_READONLY  0x0000002
#define ATTR_ARRAY     0x0000004
#define ATTR_INTEGER   0x0000010
#define ATTR_ASSOC     0x0000040
#define ATTR_CASE      0x0000700
#define ATTR_NAMEREF   0x0000800
#define ATTR_NOASSIGN  0x0004000

static pid_t shell_pid;
static char *mailbox, *claimed_mailbox;
static int (*previous_hook)(void);
static int retained_by_other_hook;

static int can_apply(void)
{
    const unsigned long required = RL_STATE_INITIALIZED | RL_STATE_TERMPREPPED | RL_STATE_READCMD;
    const unsigned long allowed = required | RL_STATE_TTYCSAVED | RL_STATE_VICMDONCE;
    if (!mailbox || getpid() != shell_pid || !interactive || !interactive_shell || restricted ||
        subshell_environment || executing || executing_builtin || parse_and_execute_level ||
        running_trap || current_command_line_count || get_current_prompt_level() != 1 ||
        rl_end || rl_done || rl_pending_input || rl_pending_signal() ||
        (rl_readline_state & required) != required || (rl_readline_state & ~allowed) ||
        !rl_instream || !rl_outstream)
        return 0;

    int input = fileno(rl_instream), output = fileno(rl_outstream);
    struct pollfd pending = { .fd = input, .events = POLLIN };
    pid_t group = getpgrp();
    return input >= 0 && output >= 0 && tcgetpgrp(input) == group &&
        tcgetpgrp(output) == group && poll(&pending, 1, 0) == 0;
}

/* The writer publishes a complete regular file by rename. Claim it separately
 * so an update published during this operation stays pending. Bound the read
 * and forbid pipes/symlinks so polling never waits on another process. */
static int read_request(char *request, size_t capacity)
{
    if (rename(mailbox, claimed_mailbox) != 0)
        return 0;
    int fd = open(claimed_mailbox, O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK);
    unlink(claimed_mailbox);
    if (fd < 0)
        return 0;

    struct stat info;
    size_t used = 0;
    if (fstat(fd, &info) == 0 && S_ISREG(info.st_mode) && info.st_uid == geteuid() &&
        info.st_size > 0 && (size_t)info.st_size < capacity) {
        while (used < capacity) {
            ssize_t count = read(fd, request + used, capacity - used);
            if (count <= 0)
                break;
            used += (size_t)count;
        }
    }
    close(fd);
    return used > 0 && used < capacity && request[used - 1] == '\0' &&
        !memchr(request, '\0', used - 1);
}

static int ordinary_path_variable(const char *name)
{
    const int incompatible = ATTR_READONLY | ATTR_ARRAY | ATTR_INTEGER | ATTR_ASSOC |
        ATTR_CASE | ATTR_NAMEREF | ATTR_NOASSIGN;
    SHELL_VAR *var = find_variable_noref(name);
    return !var || (!var->dynamic_value && !var->assign_func && !(var->attributes & incompatible));
}

static int apply_cwd(char *target)
{
    /* An exact equivalent of `builtin cd -P -- "$target"` for the absolute
     * path, without parsing shell text, expanding a path, or running any traps.
     * In particular Bash updates PWD, OLDPWD and its own cached cwd. */
    struct builtin *builtin = builtin_address_internal("cd", 0);
    /* Bash's cd can change the working directory before failing to update a
     * readonly or special PWD/OLDPWD. Do not attempt such an idle change. */
    if (!builtin || builtin->function != cd_builtin ||
        !ordinary_path_variable("PWD") || !ordinary_path_variable("OLDPWD"))
        return 0;
    int old_status = last_command_exit_value;
    WORD_LIST *old_end = loptend, *old_current = lcurrent;
    char *old_arg = list_optarg;
    int old_flags = list_optflags, old_optopt = list_optopt, old_type = list_opttype;
    int old_vars = cdable_vars, old_spelling = cdspelling;
    WORD_DESC option = { "-P", 0 }, stop = { "--", 0 }, directory = { target, 0 };
    WORD_LIST third = { NULL, &directory }, second = { &third, &stop }, first = { &second, &option };

    /* Do not use spelling corrections or a variable name on a failed exact
     * path. Do not leave a cd diagnostic in the middle of the prompt. */
    int stderr_flags = fcntl(STDERR_FILENO, F_GETFD);
    if (stderr_flags < 0)
        return 0;
    int null_fd = open("/dev/null", O_WRONLY | O_CLOEXEC);
    if (null_fd < 0)
        return 0;
    int old_stderr = fcntl(STDERR_FILENO, F_DUPFD_CLOEXEC, 10);
    if (old_stderr < 0 || dup2(null_fd, STDERR_FILENO) < 0) {
        if (old_stderr >= 0)
            close(old_stderr);
        close(null_fd);
        return 0;
    }
    close(null_fd);
    cdable_vars = cdspelling = 0;
    int result = cd_builtin(&first);
    cdable_vars = old_vars;
    cdspelling = old_spelling;
    loptend = old_end;
    lcurrent = old_current;
    list_optarg = old_arg;
    list_optflags = old_flags;
    list_optopt = old_optopt;
    list_opttype = old_type;
    last_command_exit_value = old_status;
    while (dup3(old_stderr, STDERR_FILENO, (stderr_flags & FD_CLOEXEC) ? O_CLOEXEC : 0) < 0 &&
           (errno == EINTR || errno == EBUSY))
        ;
    close(old_stderr);
    return result == 0;
}

static int osc_safe(const char *text)
{
    for (const unsigned char *p = (const unsigned char *)text; *p; ++p)
        if (*p < 32 || *p == 127)
            return 0;
    return 1;
}

static void redraw_prompt(void)
{
    /* Redraw only single-line prompts with a native Bash cwd escape and no
     * expansion. User substitutions and prompt hooks must not run twice. */
    char *ps1 = get_string_value("PS1");
    if (!ps1 || !rl_prompt || rl_display_prompt != rl_prompt || posixly_correct ||
        strchr(rl_prompt, '\n') || !osc_safe(ps1) || strchr(ps1, '`') ||
        !rl_get_termcap("ce") || !rl_get_termcap("cr"))
        return;
    int has_cwd = 0;
    for (const char *p = ps1; *p; ++p) {
        if (*p == '$')
            return;
        if (*p == '\\' && p[1]) {
            ++p;
            if (*p == 'w' || *p == 'W')
                has_cwd = 1;
        }
    }
    if (!has_cwd)
        return;

    int old_promptvars = promptvars;
    promptvars = 0;
    char *decoded = decode_prompt_string(ps1);
    promptvars = old_promptvars;
    if (!decoded)
        return;
    if (!strchr(decoded, '\n') && strcmp(decoded, rl_prompt) != 0) {
        rl_clear_visible_line();
        rl_set_prompt(decoded);
        rl_forced_update_display();
    }
    free(decoded);
}

static void apply_pending(void)
{
    if (!can_apply())
        return;

    char request[MAX_ID_LENGTH + 1 + PATH_MAX];
    if (!read_request(request, sizeof(request)))
        return;
    size_t id_length = strspn(request, "0123456789");
    if (!id_length || id_length > MAX_ID_LENGTH || request[id_length] != '\n')
        return;
    request[id_length] = '\0';
    char *target = request + id_length + 1;
    int applied = target[0] == '/' && osc_safe(target) && apply_cwd(target);
    char actual[PATH_MAX];
    if (!getcwd(actual, sizeof(actual)) || !osc_safe(actual)) {
        actual[0] = '\0';
        applied = 0;
    }
    if (applied)
        redraw_prompt();
    fprintf(rl_outstream, "\033]777;chemssh-cwd-sync;%s;%s;%s\007",
            request, applied ? "applied" : "failed", actual);
    fflush(rl_outstream);
}

static int cwd_event_hook(void)
{
    int previous_result = previous_hook ? previous_hook() : 0;
    int previous_errno = errno;
    apply_pending();
    errno = previous_errno;
    return previous_result;
}

static int install_hook(WORD_LIST *arguments)
{
    if (!arguments || arguments->next || !arguments->word || !arguments->word->word ||
        arguments->word->word[0] != '/' || retained_by_other_hook ||
        (mailbox && rl_event_hook != cwd_event_hook) ||
        !interactive_shell || subshell_environment)
        return 1;

    char *path = strdup(arguments->word->word);
    char *claimed = NULL;
    pid_t pid = getpid();
    if (!path || asprintf(&claimed, "%s.%ld", path, (long)pid) < 0) {
        free(path);
        return 1;
    }
    if (rl_event_hook != cwd_event_hook) {
        previous_hook = rl_event_hook;
        rl_event_hook = cwd_event_hook;
    }
    free(mailbox);
    free(claimed_mailbox);
    shell_pid = pid;
    mailbox = path;
    claimed_mailbox = claimed;
    return 0;
}

int chemssh_cwd_hook_builtin_load(char *name)
{
    (void)name;
    return !retained_by_other_hook && strcmp(dist_version, "5.2") == 0 &&
        rl_gnu_readline_p && rl_readline_version == 0x0802;
}

void chemssh_cwd_hook_builtin_unload(char *name)
{
    (void)name;
    if (rl_event_hook == cwd_event_hook)
        rl_event_hook = previous_hook;
    else if (mailbox)
        retained_by_other_hook = 1;
    free(mailbox);
    free(claimed_mailbox);
    mailbox = claimed_mailbox = NULL;
}

static char *doc[] = { "Register the ChemSSH cwd request mailbox for idle Bash prompts.", NULL };
struct builtin chemssh_cwd_hook_struct = {
    "chemssh_cwd_hook", install_hook, 1, doc, "chemssh_cwd_hook ABSOLUTE-MAILBOX", NULL,
};
