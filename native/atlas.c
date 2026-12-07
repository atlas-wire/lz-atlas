#define _POSIX_C_SOURCE 200809L
#include <curl/curl.h>
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <pthread.h>
#include <secp256k1_recovery.h>
#include <signal.h>
#include <sodium.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <termios.h>
#include <unistd.h>

static pthread_once_t once = PTHREAD_ONCE_INIT;
static secp256k1_context *ctx;
static void setup(void) {
  if (sodium_init() < 0 || curl_global_init(CURL_GLOBAL_DEFAULT) != CURLE_OK)
    return;
  ctx = secp256k1_context_create(SECP256K1_CONTEXT_NONE);
  unsigned char seed[32];
  randombytes_buf(seed, sizeof seed);
  if (!secp256k1_context_randomize(ctx, seed))
    abort();
  sodium_memzero(seed, sizeof seed);
}
int atlas_ready(void) { return pthread_once(&once, setup) == 0 && ctx != NULL; }
void atlas_random(unsigned char *out, size_t n) { randombytes_buf(out, n); }
void atlas_wipe(void *p, size_t n) { sodium_memzero(p, n); }
int atlas_pub(const unsigned char *sk, unsigned char *out) {
  secp256k1_pubkey pk;
  size_t n = 65;
  return secp256k1_ec_pubkey_create(ctx, &pk, sk) &&
         secp256k1_ec_pubkey_serialize(ctx, out, &n, &pk,
                                       SECP256K1_EC_UNCOMPRESSED);
}
int atlas_sign(const unsigned char *sk, const unsigned char *digest,
               unsigned char *out) {
  secp256k1_ecdsa_recoverable_signature sig;
  int rec;
  if (!secp256k1_ecdsa_sign_recoverable(ctx, &sig, digest, sk, NULL, NULL) ||
      !secp256k1_ecdsa_recoverable_signature_serialize_compact(ctx, out, &rec,
                                                               &sig) ||
      rec > 1)
    return 0;
  out[64] = (unsigned char)rec;
  return 1;
}
int atlas_recover(const unsigned char *digest, const unsigned char *sig,
                  unsigned char *out) {
  secp256k1_ecdsa_recoverable_signature recoverable;
  secp256k1_ecdsa_signature normal;
  secp256k1_pubkey pk;
  size_t n = 65;
  return sig[64] <= 1 &&
         secp256k1_ecdsa_recoverable_signature_parse_compact(ctx, &recoverable,
                                                             sig, sig[64]) &&
         secp256k1_ecdsa_recoverable_signature_convert(ctx, &normal,
                                                       &recoverable) &&
         !secp256k1_ecdsa_signature_normalize(ctx, NULL, &normal) &&
         secp256k1_ecdsa_recover(ctx, &pk, &recoverable, digest) &&
         secp256k1_ec_pubkey_serialize(ctx, out, &n, &pk,
                                       SECP256K1_EC_UNCOMPRESSED);
}
int atlas_box(int encrypt, const char *pw, size_t n, unsigned char *blob,
              unsigned char *secret) {
  unsigned char key[32];
  if (encrypt)
    randombytes_buf(blob, 40);
  if (crypto_pwhash(key, 32, pw, n, blob, 3, 67108864,
                    crypto_pwhash_ALG_ARGON2ID13)) {
    sodium_memzero(key, sizeof key);
    return 0;
  }
  int rc =
      encrypt
          ? crypto_secretbox_easy(blob + 40, secret, 32, blob + 16, key)
          : crypto_secretbox_open_easy(secret, blob + 40, 48, blob + 16, key);
  sodium_memzero(key, sizeof key);
  return rc == 0;
}
typedef size_t (*sink)(char *, size_t, size_t, void *);
static int options(CURL *h, const char *url, struct curl_slist *headers) {
  return curl_easy_setopt(h, CURLOPT_URL, url) ||
         curl_easy_setopt(h, CURLOPT_NOSIGNAL, 1L) ||
         curl_easy_setopt(h, CURLOPT_TIMEOUT_MS, 9000L) ||
         curl_easy_setopt(h, CURLOPT_CONNECTTIMEOUT_MS, 4000L) ||
         curl_easy_setopt(h, CURLOPT_SSLVERSION, (long)CURL_SSLVERSION_TLSv1_2) ||
         curl_easy_setopt(h, CURLOPT_SSL_VERIFYPEER, 1L) ||
         curl_easy_setopt(h, CURLOPT_SSL_VERIFYHOST, 2L) ||
         curl_easy_setopt(h, CURLOPT_PROTOCOLS_STR, "https,wss,http,ws") ||
         curl_easy_setopt(h, CURLOPT_HTTPHEADER, headers);
}
static struct curl_slist *headers(const char *api) {
  struct curl_slist *list =
      curl_slist_append(NULL, "Content-Type: application/json");
  if (list && api && *api) {
    struct curl_slist *next = curl_slist_append(list, api);
    if (!next)
      curl_slist_free_all(list);
    list = next;
  }
  return list;
}
CURL *atlas_http_open(void) { return curl_easy_init(); }
int atlas_http(CURL *h, const char *url, const char *api, const char *auth,
               const char *body, sink write, void *data) {
  curl_easy_reset(h);
  struct curl_slist *list = headers(api);
  if (list && auth && *auth) {
    struct curl_slist *next = curl_slist_append(list, auth);
    if (!next)
      curl_slist_free_all(list);
    list = next;
  }
  int rc = -1;
  if (list && !options(h, url, list) &&
      !curl_easy_setopt(h, CURLOPT_WRITEFUNCTION, write) &&
      !curl_easy_setopt(h, CURLOPT_WRITEDATA, data) &&
      (!body || !curl_easy_setopt(h, CURLOPT_POSTFIELDS, body))) {
    long code = 0;
    rc = curl_easy_perform(h);
    if (!rc) {
      curl_easy_getinfo(h, CURLINFO_RESPONSE_CODE, &code);
      rc = (int)code;
    } else
      rc = -rc;
  }
  curl_easy_reset(h);
  curl_slist_free_all(list);
  return rc;
}
CURL *atlas_ws(const char *url, const char *api) {
  CURL *h = curl_easy_init();
  if (!h)
    return NULL;
  struct curl_slist *list = headers(api);
  int err = !list || options(h, url, list) ||
            curl_easy_setopt(h, CURLOPT_CONNECT_ONLY, 2L) ||
            curl_easy_perform(h);
  curl_easy_setopt(h, CURLOPT_HTTPHEADER, NULL);
  curl_slist_free_all(list);
  if (err) {
    curl_easy_cleanup(h);
    return NULL;
  }
  return h;
}
int atlas_send(CURL *h, const char *msg, size_t n) {
  if (n == 0) {
    size_t sent = 0;
    return curl_ws_send(h, "", 0, &sent, 0, CURLWS_TEXT) == CURLE_OK;
  }
  size_t offset = 0;
  int tries = 0;
  while (offset < n) {
    size_t sent = 0;
    curl_off_t frag = offset == 0 ? (curl_off_t)n : 0;
    unsigned int flags =
        offset == 0 ? (CURLWS_TEXT | CURLWS_OFFSET) : CURLWS_OFFSET;
    CURLcode rc =
        curl_ws_send(h, msg + offset, n - offset, &sent, frag, flags);
    if (rc == CURLE_OK) {
      if (sent == 0)
        return 0;
      offset += sent;
    } else if (rc == CURLE_AGAIN) {
      if (++tries > 100)
        return 0;
      curl_socket_t sock;
      if (curl_easy_getinfo(h, CURLINFO_ACTIVESOCKET, &sock) ||
          sock == CURL_SOCKET_BAD)
        return 0;
      struct pollfd fd = {sock, POLLOUT, 0};
      if (poll(&fd, 1, 100) < 0 && errno != EINTR)
        return 0;
    } else {
      return 0;
    }
  }
  return 1;
}
int atlas_recv(CURL *h, unsigned char *buf, size_t cap, size_t *n, int *end) {
  const struct curl_ws_frame *meta = NULL;
  CURLcode rc = curl_ws_recv(h, buf, cap, n, &meta);
  if (rc == CURLE_AGAIN) {
    curl_socket_t sock;
    if (curl_easy_getinfo(h, CURLINFO_ACTIVESOCKET, &sock) ||
        sock == CURL_SOCKET_BAD)
      return -1;
    struct pollfd fd = {sock, POLLIN, 0};
    return poll(&fd, 1, 100) < 0 ? -1 : 0;
  }
  if (rc || !meta || meta->flags & (CURLWS_CLOSE | CURLWS_BINARY))
    return -1;
  if (meta->flags & (CURLWS_PING | CURLWS_PONG)) {
    *n = 0;
    return 0;
  }
  *end = meta->bytesleft == 0 && !(meta->flags & CURLWS_CONT);
  return 1;
}
void atlas_ws_close(CURL *h) { curl_easy_cleanup(h); }

int atlas_has_websockets(void) {
  const char *const *protocol = curl_version_info(CURLVERSION_NOW)->protocols;
  while (*protocol)
    if (!strcmp(*protocol++, "wss"))
      return 1;
  return 0;
}

static volatile sig_atomic_t stopping = 0;
static void stop_handler(int sig) {
  (void)sig;
  stopping = 1;
}
int atlas_stop_signals(void) {
  struct sigaction action = {0};
  action.sa_handler = stop_handler;
  sigemptyset(&action.sa_mask);
  return sigaction(SIGTERM, &action, NULL) == 0 &&
         sigaction(SIGINT, &action, NULL) == 0;
}
int atlas_stopping(void) { return stopping; }
int atlas_readable(int fd, int ms) {
  struct pollfd pollfd = {fd, POLLIN, 0};
  int result = poll(&pollfd, 1, ms);
  return result < 0 && errno == EINTR ? 0 : result;
}
int atlas_read_password(const char *prompt, unsigned char *out, size_t cap,
                        size_t *len) {
  if (!prompt || !out || !len || cap == 0)
    return 0;
  *len = 0;
  int fd = open("/dev/tty", O_RDWR | O_NOCTTY);
  if (fd < 0)
    return 0;
  struct termios old_t, new_t;
  if (tcgetattr(fd, &old_t) != 0) {
    close(fd);
    return 0;
  }
  new_t = old_t;
  new_t.c_lflag &= ~(tcflag_t)ECHO;
  if (tcsetattr(fd, TCSAFLUSH, &new_t) != 0) {
    close(fd);
    return 0;
  }
  size_t plen = strlen(prompt);
  size_t wrote = 0;
  int ok = 1;
  while (wrote < plen) {
    ssize_t w = write(fd, prompt + wrote, plen - wrote);
    if (w < 0) {
      if (errno == EINTR)
        continue;
      ok = 0;
      break;
    }
    wrote += (size_t)w;
  }
  size_t pos = 0;
  unsigned char ch = 0;
  while (ok) {
    ssize_t r = read(fd, &ch, 1);
    if (r < 0) {
      if (errno == EINTR)
        continue;
      ok = 0;
      break;
    }
    if (r == 0 || ch == '\n')
      break;
    if (pos == cap) {
      ok = 0;
      break;
    }
    out[pos++] = ch;
  }
  sodium_memzero(&ch, 1);
  {
    const char nl = '\n';
    ssize_t ign = write(fd, &nl, 1);
    (void)ign;
  }
  if (tcsetattr(fd, TCSAFLUSH, &old_t) != 0)
    ok = 0;
  close(fd);
  if (!ok) {
    sodium_memzero(out, cap);
    *len = 0;
    return 0;
  }
  *len = pos;
  return 1;
}
