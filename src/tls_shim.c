#include <mbedtls/build_info.h>
#include <mbedtls/ssl.h>
#include <mbedtls/x509_crt.h>
#include <mbedtls/error.h>
#include <mbedtls/net_sockets.h>
#if MBEDTLS_VERSION_NUMBER >= 0x04000000
#include <psa/crypto.h>
#else
#include <mbedtls/entropy.h>
#include <mbedtls/ctr_drbg.h>
#endif
#include <stdlib.h>
#include <string.h>
#include <stdio.h>
#include <sys/socket.h>

typedef struct { int fd; } pg_io;
typedef struct {
    mbedtls_ssl_context ssl; mbedtls_ssl_config conf; mbedtls_x509_crt ca;
#if MBEDTLS_VERSION_NUMBER < 0x04000000
    mbedtls_ctr_drbg_context drbg; mbedtls_entropy_context ent;
#endif
    pg_io io; char err[200];
} pg_tls;

static int pg_send(void *ctx, const unsigned char *buf, size_t len) {
    ssize_t n = send(((pg_io *)ctx)->fd, buf, len, 0);
    return n < 0 ? MBEDTLS_ERR_NET_SEND_FAILED : (int)n;
}
static int pg_recv(void *ctx, unsigned char *buf, size_t len) {
    ssize_t n = recv(((pg_io *)ctx)->fd, buf, len, 0);
    if (n < 0) return MBEDTLS_ERR_NET_RECV_FAILED;
    return n == 0 ? MBEDTLS_ERR_NET_CONN_RESET : (int)n;
}

static void pg_free(pg_tls *t) {
    mbedtls_ssl_free(&t->ssl); mbedtls_ssl_config_free(&t->conf); mbedtls_x509_crt_free(&t->ca);
#if MBEDTLS_VERSION_NUMBER < 0x04000000
    mbedtls_ctr_drbg_free(&t->drbg); mbedtls_entropy_free(&t->ent);
#endif
    free(t);
}

pg_tls *pg_tls_connect(int fd, const char *host, const unsigned char *ca_buf, size_t ca_len,
                       int insecure, char *err_out, size_t err_len) {
    pg_tls *t = calloc(1, sizeof *t);
    if (!t) {
        if (err_len) snprintf(err_out, err_len, "out of memory");
        return NULL;
    }
    int rc = 0;
    t->io.fd = fd;
    mbedtls_ssl_init(&t->ssl); mbedtls_ssl_config_init(&t->conf); mbedtls_x509_crt_init(&t->ca);
#if MBEDTLS_VERSION_NUMBER >= 0x04000000
    psa_status_t ps = psa_crypto_init();
    if (ps != 0) {
        if (err_len) snprintf(err_out, err_len, "psa_crypto_init %d", (int)ps);
        pg_free(t);
        return NULL;
    }
#else
    mbedtls_ctr_drbg_init(&t->drbg); mbedtls_entropy_init(&t->ent);
    const char *pers = "pinggrid";
    if ((rc = mbedtls_ctr_drbg_seed(&t->drbg, mbedtls_entropy_func, &t->ent, (const unsigned char *)pers, strlen(pers))) != 0) goto fail;
#endif
    if (!insecure) {
        if (!ca_buf || ca_len == 0 || ca_len == (size_t)-1) {
            rc = MBEDTLS_ERR_X509_BAD_INPUT_DATA;
            goto fail;
        }
        /* mbedtls_x509_crt_parse wants a NUL-terminated PEM buffer and a length
         * that includes the terminator. */
        unsigned char *pem = malloc(ca_len + 1);
        if (!pem) { rc = MBEDTLS_ERR_X509_ALLOC_FAILED; goto fail; }
        memcpy(pem, ca_buf, ca_len);
        pem[ca_len] = 0;
        rc = mbedtls_x509_crt_parse(&t->ca, pem, ca_len + 1);
        free(pem);
        if (rc < 0) goto fail;
    }
    if ((rc = mbedtls_ssl_config_defaults(&t->conf, MBEDTLS_SSL_IS_CLIENT, MBEDTLS_SSL_TRANSPORT_STREAM, MBEDTLS_SSL_PRESET_DEFAULT)) != 0) goto fail;
#if MBEDTLS_VERSION_NUMBER < 0x04000000
    mbedtls_ssl_conf_rng(&t->conf, mbedtls_ctr_drbg_random, &t->drbg);
#endif
    mbedtls_ssl_conf_authmode(&t->conf, insecure ? MBEDTLS_SSL_VERIFY_NONE : MBEDTLS_SSL_VERIFY_REQUIRED);
    if (!insecure) mbedtls_ssl_conf_ca_chain(&t->conf, &t->ca, NULL);
    if ((rc = mbedtls_ssl_setup(&t->ssl, &t->conf)) != 0) goto fail;
    if ((rc = mbedtls_ssl_set_hostname(&t->ssl, host)) != 0) goto fail;
    mbedtls_ssl_set_bio(&t->ssl, &t->io, pg_send, pg_recv, NULL);
    while ((rc = mbedtls_ssl_handshake(&t->ssl)) != 0) {
        if (rc != MBEDTLS_ERR_SSL_WANT_READ && rc != MBEDTLS_ERR_SSL_WANT_WRITE) goto fail;
    }
    return t;
fail:
    if (err_len) { mbedtls_strerror(rc, t->err, sizeof t->err); snprintf(err_out, err_len, "mbedtls -0x%04x: %s", -rc, t->err); }
    pg_free(t);
    return NULL;
}

static int pg_retryable(int rc) {
    if (rc == MBEDTLS_ERR_SSL_WANT_READ || rc == MBEDTLS_ERR_SSL_WANT_WRITE) return 1;
#ifdef MBEDTLS_ERR_SSL_RECEIVED_NEW_SESSION_TICKET
    if (rc == MBEDTLS_ERR_SSL_RECEIVED_NEW_SESSION_TICKET) return 1;
#endif
    return 0;
}
int pg_tls_write(pg_tls *t, const unsigned char *buf, size_t len) {
    int rc;
    while ((rc = mbedtls_ssl_write(&t->ssl, buf, len)) <= 0) {
        if (!pg_retryable(rc)) return rc;
    }
    return rc;
}
int pg_tls_read(pg_tls *t, unsigned char *buf, size_t len) {
    int rc;
    while ((rc = mbedtls_ssl_read(&t->ssl, buf, len)) <= 0) {
        if (!pg_retryable(rc)) return rc;
    }
    return rc;
}
const char *pg_tls_version(pg_tls *t) { return mbedtls_ssl_get_version(&t->ssl); }
void pg_tls_close(pg_tls *t) {
    mbedtls_ssl_close_notify(&t->ssl);
    pg_free(t);
}
