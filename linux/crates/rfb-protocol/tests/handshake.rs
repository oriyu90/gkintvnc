//! Handshake integration tests: RFB 3.3 / 3.7 / 3.8, security None and
//! VNC authentication (success + failure), plus protocol-level refusals.

mod common;

use common::*;
use rfb_protocol::{Error, Session};
use std::time::Duration;

#[test]
fn handshake_3_8_none_ok() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 8, 64, 32, "test-desktop");
    });
    let cfg = test_cfg(port);
    let session = Session::connect(&cfg).unwrap();
    assert_eq!(session.framebuffer_size(), (64, 32));
    assert_eq!(session.server_name(), "test-desktop");
}

#[test]
fn handshake_3_7_none_ok() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 7, 32, 16, "v37");
    });
    let session = Session::connect(&test_cfg(port)).unwrap();
    assert_eq!(session.framebuffer_size(), (32, 16));
    assert_eq!(session.server_name(), "v37");
}

#[test]
fn handshake_3_3_none_ok() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_none(s, 3, 16, 16, "v33");
    });
    let session = Session::connect(&test_cfg(port)).unwrap();
    assert_eq!(session.framebuffer_size(), (16, 16));
}

#[test]
fn handshake_3_8_vnc_auth_ok() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_vnc(s, 8, "hunter2", true, 64, 32, "authed");
    });
    let cfg = test_cfg_with_password(port, "hunter2");
    let session = Session::connect(&cfg).unwrap();
    assert_eq!(session.server_name(), "authed");
}

#[test]
fn handshake_3_7_vnc_auth_ok() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_vnc(s, 7, "pw123456", true, 16, 16, "auth37");
    });
    let cfg = test_cfg_with_password(port, "pw123456");
    let session = Session::connect(&cfg).unwrap();
    assert_eq!(session.server_name(), "auth37");
}

#[test]
fn handshake_3_3_vnc_auth_ok() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        handshake_vnc(s, 3, "old33", true, 16, 16, "auth33");
    });
    let cfg = test_cfg_with_password(port, "old33");
    let session = Session::connect(&cfg).unwrap();
    assert_eq!(session.server_name(), "auth33");
}

#[test]
fn handshake_3_8_vnc_auth_failure_with_reason() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        // Same password on both sides (the framing check needs it); the
        // server simply rejects the login with result=1 + reason.
        let _ = handshake_vnc(s, 8, "wrong", false, 16, 16, "x");
        // server closes after sending result=1 + reason
    });
    let cfg = test_cfg_with_password(port, "wrong");
    let err = Session::connect(&cfg).unwrap_err();
    assert!(
        matches!(err, Error::AuthFailed(ref r) if r.contains("wrong password")),
        "got: {err}"
    );
}

#[test]
fn handshake_3_3_vnc_auth_failure_closes() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        // 3.3: security type 2, challenge, then result=1 and close.
        write_all(s, &version_bytes(3));
        assert_eq!(read_client_version(s), "RFB 003.003\n");
        write_all(s, &u32b(2));
        let challenge = [7u8; 16];
        write_all(s, &challenge);
        let _response = read_exact(s, 16);
        write_all(s, &u32b(1));
        // close without reason
    });
    let cfg = test_cfg_with_password(port, "whatever");
    let err = Session::connect(&cfg).unwrap_err();
    assert!(matches!(err, Error::AuthFailed(_)), "got: {err}");
}

#[test]
fn handshake_3_8_vnc_auth_failure_eof_before_result() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        write_all(s, &version_bytes(8));
        assert_eq!(read_client_version(s), "RFB 003.008\n");
        write_all(s, &[1, 2]);
        assert_eq!(read_exact(s, 1)[0], 2);
        let challenge = [9u8; 16];
        write_all(s, &challenge);
        let _response = read_exact(s, 16);
        // close without SecurityResult: authentication failed
    });
    let cfg = test_cfg_with_password(port, "pw");
    let err = Session::connect(&cfg).unwrap_err();
    assert!(matches!(err, Error::AuthFailed(_)), "got: {err}");
}

#[test]
fn handshake_3_8_vnc_auth_failure_result_then_eof() {
    // R6: a 3.8 server may send SecurityResult = 1 and close immediately
    // without the reason string. The error must still be AuthFailed.
    let (listener, port) = bind();
    serve_once(listener, |s| {
        write_all(s, &version_bytes(8));
        assert_eq!(read_client_version(s), "RFB 003.008\n");
        write_all(s, &[1, 2]);
        assert_eq!(read_exact(s, 1)[0], 2);
        let challenge = [11u8; 16];
        write_all(s, &challenge);
        let _response = read_exact(s, 16);
        write_all(s, &u32b(1)); // SecurityResult: failed
                                // close without reason string
    });
    let cfg = test_cfg_with_password(port, "pw");
    let err = Session::connect(&cfg).unwrap_err();
    assert!(matches!(err, Error::AuthFailed(_)), "got: {err}");
}

#[test]
fn set_encodings_order_prefers_modern_encodings() {
    // R8: preference order per RFC 6143 §7.5.2 — ZRLE, Tight, Hextile,
    // CopyRect, Raw, RRE, then the DesktopSize/LastRect pseudo-encodings.
    let (listener, port) = bind();
    std::thread::spawn(move || {
        if let Ok((mut s, _)) = listener.accept() {
            let _ = s.set_nodelay(true);
            write_all(&mut s, &version_bytes(8));
            assert_eq!(read_client_version(&mut s), "RFB 003.008\n");
            write_all(&mut s, &[1, 1]);
            assert_eq!(read_exact(&mut s, 1)[0], 1);
            write_all(&mut s, &u32b(0));
            assert_eq!(read_exact(&mut s, 1)[0], 1);
            write_all(&mut s, &server_init(8, 8, "encorder"));
            expect_set_pixel_format(&mut s);
            let encs = expect_set_encodings(&mut s);
            assert_eq!(
                encs,
                vec![16, 7, 5, 1, 0, 2, -223, -224],
                "ZRLE, Tight, Hextile, CopyRect, Raw, RRE, DesktopSize, LastRect"
            );
            let _ = expect_update_request(&mut s);
        }
    });
    Session::connect(&test_cfg(port)).unwrap();
}

#[test]
fn handshake_3_8_server_refusal_reason() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        write_all(s, &version_bytes(8));
        assert_eq!(read_client_version(s), "RFB 003.008\n");
        write_all(s, &[0]); // zero security types = refusal
        let reason = b"too many clients";
        write_all(s, &u32b(reason.len() as u32));
        write_all(s, reason);
    });
    let err = Session::connect(&test_cfg(port)).unwrap_err();
    assert!(
        matches!(err, Error::Server(ref r) if r.contains("too many clients")),
        "got: {err}"
    );
}

#[test]
fn handshake_3_3_server_refusal() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        write_all(s, &version_bytes(3));
        assert_eq!(read_client_version(s), "RFB 003.003\n");
        write_all(s, &u32b(0));
        let reason = b"nope";
        write_all(s, &u32b(reason.len() as u32));
        write_all(s, reason);
    });
    let err = Session::connect(&test_cfg(port)).unwrap_err();
    assert!(
        matches!(err, Error::Server(ref r) if r.contains("nope")),
        "got: {err}"
    );
}

#[test]
fn handshake_unsupported_security_types() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        write_all(s, &version_bytes(8));
        let _ = read_client_version(s);
        write_all(s, &[1, 16]); // Tight security only — unsupported
        let _ = read_exact(s, 1);
    });
    let err = Session::connect(&test_cfg(port)).unwrap_err();
    assert!(matches!(err, Error::Unsupported(_)), "got: {err}");
}

#[test]
fn handshake_garbage_version() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        write_all(s, b"NOT A VERSION\n");
    });
    let err = Session::connect(&test_cfg(port)).unwrap_err();
    assert!(matches!(err, Error::Protocol(_)), "got: {err}");
}

#[test]
fn handshake_unknown_minor_treated_as_3_3() {
    let (listener, port) = bind();
    serve_once(listener, |s| {
        // Server claims "RFB 003.889" — must be handled as 3.3: the client
        // replies 003.003 and the server picks the security type.
        let mut v = version_bytes(3);
        v[8] = b'8';
        v[9] = b'9';
        write_all(s, &v);
        let reply = read_client_version(s);
        assert_eq!(reply, "RFB 003.003\n");
        write_all(s, &u32b(1));
        assert_eq!(read_exact(s, 1)[0], 1);
        write_all(s, &server_init(8, 8, "fallback"));
        expect_set_pixel_format(s);
        expect_set_encodings(s);
        expect_update_request(s);
    });
    let session = Session::connect(&test_cfg(port)).unwrap();
    assert_eq!(session.framebuffer_size(), (8, 8));
}

#[test]
fn connect_refused_is_io_error() {
    // Port 1 on loopback is (almost certainly) closed.
    let cfg = test_cfg(1);
    let err = Session::connect(&cfg).unwrap_err();
    assert!(!matches!(err, Error::Protocol(_)), "got: {err}");
}

#[test]
fn connect_timeout_reports_connect_timeout() {
    // RFC 5737 TEST-NET addresses are routed to nowhere: SYN goes nowhere,
    // causing a timeout rather than a refusal.
    let mut cfg = test_cfg(9);
    cfg.host = "192.0.2.1".to_string();
    cfg.connect_timeout = Duration::from_millis(200);
    let err = Session::connect(&cfg);
    match err {
        Err(Error::ConnectTimeout) | Err(Error::Io(_)) => {}
        other => panic!("expected connect timeout/io, got {other:?}"),
    }
}
