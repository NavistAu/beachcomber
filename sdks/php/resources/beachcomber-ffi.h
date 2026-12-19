#define FFI_SCOPE "beachcomber"
#define FFI_LIB "libbeachcomber.so"

typedef struct BcClient BcClient;
typedef struct BcSession BcSession;
typedef struct BcWatch BcWatch;

const char *bc_version(void);
void *bc_socket_path(void);

BcClient *bc_client_new(const char *options_json);
void bc_client_free(BcClient *client);

void *bc_put(BcClient *client, const char *key, const char *json_data, const char *ttl, const char *path, _Bool persist);
void *bc_refresh(BcClient *client, const char *key, const char *path);
void *bc_status(BcClient *client);
void *bc_introspect(BcClient *client, const char *subject, const char *options_json);
void *bc_hello(BcClient *client);
void *bc_get(BcClient *client, const char *key, const char *cwd, const char *env_json, const char *options_json);
void *bc_eval(BcClient *client, const char *template_str, const char *cwd, const char *env_json);
void *bc_io(BcClient *client, const char *put_key, const char *get_key, const char *json_input, const char *cwd, const char *env_json, const char *options_json);

BcSession *bc_session_open(BcClient *client);
void bc_session_close(BcSession *session);
void *bc_session_get(BcSession *session, const char *key, const char *cwd, const char *env_json, const char *options_json);
void *bc_session_put(BcSession *session, const char *key, const char *json_data, const char *ttl, const char *path, _Bool persist);
void *bc_session_io(BcSession *session, const char *put_key, const char *get_key, const char *json_input, const char *cwd, const char *env_json, const char *options_json);
void *bc_session_refresh(BcSession *session, const char *key, const char *path);
void *bc_session_set_context(BcSession *session, const char *path);

BcWatch *bc_watch_open(BcClient *client, const char *key, const char *cwd, const char *env_json);
void *bc_watch_next(BcWatch *w, int32_t timeout_ms);
void bc_watch_cancel(BcWatch *w);
void bc_watch_free(BcWatch *w);

void bc_string_free(void *ptr);
