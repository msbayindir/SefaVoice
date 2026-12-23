//! Yerel aday toplama, adres sınıfı, kanonik biçim ve karşıdan gelen aday süzgeci (T010).
//!
//! **Yerel arayüz adresleri** bağımlılıksız bulunur: her hedef için UDP soketi açılıp
//! `connect` çağrılır ve işletim sisteminin o hedef için seçtiği kaynak adres okunur
//! (`connect` UDP'de yalnız rota seçer, **paket göndermez**). Hedefler belgelendirme ve özel
//! aralıklardandır; böylece varsayılan rota (ev ağı), özel ağ yolları (çok kartlı makine, VPN)
//! ve overlay (100.64.0.0/10: ör. Tailscale) arayüzleri ayrı ayrı yakalanır (T006-D6).
//! Sınırlama: aynı hedef aralığına iki arayüz yönleniyorsa yalnız rota tablosunun seçtiği
//! görünür; Windows'ta `GetAdaptersAddresses` tam liste verirdi (T011 platform katmanı).
//!
//! **Kanonik biçim (T007H-D3):** IPv4-eşlemeli IPv6 (`::ffff:a.b.c.d`) → IPv4; IPv6 akış
//! etiketi atılır; kapsam kimliği gerektiren adres (bağlantı-yerel `fe80::/10` ya da kapsam
//! kimliği ≠ 0) **reddedilir** (başka makinede anlamı yoktur).
//!
//! **Karşıdan gelen aday süzgeci (yansıtma koruması):** belirtilmemiş, çok noktaya yayın,
//! yayın, IPv6 bağlantı-yerel, (yapılandırma izin vermedikçe) geri döngü adresleri ve port 0
//! atılır; kendi yerel adaylarımızla aynı olanlar da atılır (kendimizi aramayız). Sayı
//! [`MAX_CANDIDATES`] ile sınırlıdır. Hız sınırı oturum katmanındadır.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};

use sv_core::net::control::{Candidate, CandidateList, MAX_CANDIDATES};

/// Adres sınıfı (bağlantı modu raporu ve süzgeç için).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AddrClass {
    /// Geri döngü.
    Loopback,
    /// Belirtilmemiş, çok noktaya yayın ya da yayın: aday olamaz.
    Unusable,
    /// Bağlantı-yerel (169.254/16, fe80::/10).
    LinkLocal,
    /// Özel ağ (RFC 1918, IPv6 ULA fc00::/7).
    Private,
    /// Paylaşılan adres alanı 100.64.0.0/10: CGNAT ya da overlay (Tailscale vb.).
    SharedOrOverlay,
    /// Genel IPv4.
    PublicV4,
    /// Genel IPv6.
    PublicV6,
}

/// IP'nin sınıfı (IPv4-eşlemeli IPv6 önce IPv4'e çevrilir).
pub fn classify_ip(ip: IpAddr) -> AddrClass {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let [a, b, _, _] = v4.octets();
            if v4.is_loopback() {
                AddrClass::Loopback
            } else if v4.is_unspecified() || v4.is_multicast() || v4.is_broadcast() {
                AddrClass::Unusable
            } else if v4.is_link_local() {
                AddrClass::LinkLocal
            } else if v4.is_private() {
                AddrClass::Private
            } else if a == 100 && (b & 0xC0) == 64 {
                AddrClass::SharedOrOverlay
            } else {
                AddrClass::PublicV4
            }
        }
        IpAddr::V6(v6) => {
            let [s0, ..] = v6.segments();
            if v6.is_loopback() {
                AddrClass::Loopback
            } else if v6.is_unspecified() || v6.is_multicast() {
                AddrClass::Unusable
            } else if (s0 & 0xFFC0) == 0xFE80 {
                AddrClass::LinkLocal
            } else if (s0 & 0xFE00) == 0xFC00 {
                AddrClass::Private
            } else {
                AddrClass::PublicV6
            }
        }
    }
}

/// Kanonik adres: IPv4-eşlemeli → IPv4, akış etiketi 0; kapsam kimliği gerektiren (ya da
/// taşıyan) IPv6 adresi `None` (T007H-D3).
pub fn canonical(addr: SocketAddr) -> Option<SocketAddr> {
    match addr {
        SocketAddr::V4(_) => Some(addr),
        SocketAddr::V6(v6) => {
            if let Some(v4) = v6.ip().to_ipv4_mapped() {
                return Some(SocketAddr::new(IpAddr::V4(v4), v6.port()));
            }
            if v6.scope_id() != 0 || classify_ip(IpAddr::V6(*v6.ip())) == AddrClass::LinkLocal {
                return None;
            }
            Some(SocketAddr::new(IpAddr::V6(*v6.ip()), v6.port()))
        }
    }
}

/// Karşıdan (davet, yanıt kodu, aday güncellemesi, kayıt) gelen adres aranabilir mi.
pub fn acceptable_remote(addr: SocketAddr, allow_loopback: bool) -> bool {
    if addr.port() == 0 {
        return false;
    }
    match classify_ip(addr.ip()) {
        AddrClass::Unusable => false,
        AddrClass::Loopback => allow_loopback,
        AddrClass::LinkLocal => !addr.is_ipv6(),
        _ => true,
    }
}

/// Karşıdan gelen aday listesini süzer: kanonik biçim, [`acceptable_remote`], kendi
/// adaylarımız (`own`) değil, yinelenmeyen; en çok [`MAX_CANDIDATES`].
pub fn filter_remote(
    list: &[SocketAddr],
    own: &[SocketAddr],
    allow_loopback: bool,
) -> Vec<SocketAddr> {
    let mut out: Vec<SocketAddr> = Vec::with_capacity(MAX_CANDIDATES);
    for a in list {
        if out.len() >= MAX_CANDIDATES {
            break;
        }
        let Some(a) = canonical(*a) else {
            continue;
        };
        if acceptable_remote(a, allow_loopback) && !own.contains(&a) && !out.contains(&a) {
            out.push(a);
        }
    }
    out
}

/// Rota yoklama hedefleri (paket gönderilmez). İlk IPv4 hedefi varsayılan rotadır.
const V4_PROBES: [Ipv4Addr; 5] = [
    Ipv4Addr::new(192, 0, 2, 1),       // TEST-NET-1: varsayılan rota
    Ipv4Addr::new(10, 255, 255, 254),  // 10/8 yolu (VPN, ikinci kart)
    Ipv4Addr::new(172, 31, 255, 254),  // 172.16/12 yolu
    Ipv4Addr::new(192, 168, 255, 254), // 192.168/16 yolu
    Ipv4Addr::new(100, 100, 100, 100), // 100.64/10 yolu (overlay: Tailscale)
];
/// IPv6 varsayılan rota yoklaması (belgelendirme öneki).
const V6_PROBE: Ipv6Addr = Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 1);

/// Yerel IPv6 aday olabilir mi (T024): yalnız genel tekil yayın (2000::/3); belgeleme
/// 2001:db8::/32 ve 3fff::/20, Teredo 2001::/32 ve 6to4 2002::/16 hariç. Döngü, bağlantı-yerel,
/// ULA, çok noktaya yayın ve IPv4-eşlemeli adresler zaten 2000::/3 dışındadır.
///
/// Yalnız **kendi** adresimiz içindir; eşten gelen adayların süzgeci [`acceptable_remote`]'tur.
pub const fn local_v6_usable(ip: Ipv6Addr) -> bool {
    let [s0, s1, ..] = ip.segments();
    let global_unicast = (s0 & 0xE000) == 0x2000;
    let teredo_or_doc = s0 == 0x2001 && (s1 == 0 || s1 == 0x0DB8);
    let six_to_four = s0 == 0x2002;
    let doc2 = s0 == 0x3FFF && (s1 & 0xF000) == 0;
    global_unicast && !teredo_or_doc && !six_to_four && !doc2
}

fn route_source(target: SocketAddr) -> Option<IpAddr> {
    let bind = match target {
        SocketAddr::V4(_) => SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
        SocketAddr::V6(_) => SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0),
    };
    let s = UdpSocket::bind(bind).ok()?;
    s.connect(target).ok()?;
    let ip = s.local_addr().ok()?.ip();
    match classify_ip(ip) {
        AddrClass::Loopback | AddrClass::Unusable => None,
        AddrClass::LinkLocal if ip.is_ipv6() => None,
        _ => Some(ip),
    }
}

/// Yerel arayüz adresleri (varsayılan rotanınki önce; yinelenmeyen). `ipv6`: IPv6 varsayılan
/// rota adresi de istensin mi (uç noktanın IPv6 soketi varsa); en çok **bir** IPv6 adresi, en
/// sonda ve yalnız [`local_v6_usable`] ise.
pub fn local_interface_ips(ipv6: bool) -> Vec<IpAddr> {
    let mut out: Vec<IpAddr> = Vec::new();
    for t in V4_PROBES {
        if let Some(ip) = route_source(SocketAddr::new(IpAddr::V4(t), 9))
            && !out.contains(&ip)
        {
            out.push(ip);
        }
    }
    if ipv6
        && let Some(IpAddr::V6(ip)) = route_source(SocketAddr::new(IpAddr::V6(V6_PROBE), 9))
        && local_v6_usable(ip)
    {
        out.push(IpAddr::V6(ip));
    }
    out
}

/// Aday listesi: önce kararlı ve kullanıcının verdiği adresler (`manual`, girildiği sırayla),
/// sonra STUN'un bildirdiği dış adres, sonra yerel arayüzler (`local`). Port 0 → `port`
/// (IPv6 için `v6_port`, yoksa IPv6 atlanır). Kanonik, yinelenmeyen, en çok
/// [`MAX_CANDIDATES`]. Adresler loglanmaz.
pub fn build_list(
    manual: &[SocketAddr],
    stun: Option<SocketAddr>,
    local: &[IpAddr],
    port: u16,
    v6_port: Option<u16>,
) -> CandidateList {
    let mut list = CandidateList::new();
    let locals = local.iter().map(|ip| SocketAddr::new(*ip, 0));
    for a in manual.iter().copied().chain(stun).chain(locals) {
        let Some(mut a) = canonical(a) else {
            continue;
        };
        if a.port() == 0 {
            match (a.is_ipv6(), v6_port) {
                (false, _) => a.set_port(port),
                (true, Some(p)) => a.set_port(p),
                (true, None) => continue,
            }
        }
        if list.as_slice().iter().any(|c| c.socket_addr() == a) {
            continue;
        }
        if let Ok(c) = Candidate::new(a)
            && list.push(c).is_err()
        {
            break;
        }
    }
    list
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn sa(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    #[test]
    fn classes() {
        let c = |s: &str| classify_ip(s.parse().unwrap());
        assert_eq!(c("127.0.0.1"), AddrClass::Loopback);
        assert_eq!(c("0.0.0.0"), AddrClass::Unusable);
        assert_eq!(c("255.255.255.255"), AddrClass::Unusable);
        assert_eq!(c("224.0.0.251"), AddrClass::Unusable);
        assert_eq!(c("169.254.3.4"), AddrClass::LinkLocal);
        assert_eq!(c("192.168.1.2"), AddrClass::Private);
        assert_eq!(c("10.1.2.3"), AddrClass::Private);
        assert_eq!(c("100.101.102.103"), AddrClass::SharedOrOverlay);
        assert_eq!(c("100.128.0.1"), AddrClass::PublicV4);
        assert_eq!(c("203.0.113.7"), AddrClass::PublicV4);
        assert_eq!(c("::1"), AddrClass::Loopback);
        assert_eq!(c("fe80::1"), AddrClass::LinkLocal);
        assert_eq!(c("fd00::1"), AddrClass::Private);
        assert_eq!(c("2001:db8::1"), AddrClass::PublicV6);
        assert_eq!(c("::ffff:192.168.1.2"), AddrClass::Private);
    }

    #[test]
    fn canonical_form() {
        assert_eq!(
            canonical(sa("[::ffff:203.0.113.7]:5")),
            Some(sa("203.0.113.7:5"))
        );
        assert_eq!(canonical(sa("[fe80::1]:5")), None);
        let mut v6: std::net::SocketAddrV6 = "[2001:db8::1]:5".parse().unwrap();
        v6.set_flowinfo(7);
        assert_eq!(canonical(SocketAddr::V6(v6)), Some(sa("[2001:db8::1]:5")));
        v6.set_scope_id(3);
        assert_eq!(canonical(SocketAddr::V6(v6)), None);
    }

    #[test]
    fn remote_filter() {
        let own = [sa("192.168.1.5:47000")];
        let got = filter_remote(
            &[
                sa("0.0.0.0:1"),
                sa("127.0.0.1:1"),
                sa("224.0.0.1:1"),
                sa("[fe80::1]:1"),
                sa("203.0.113.1:0"),
                sa("192.168.1.5:47000"),
                sa("[::ffff:203.0.113.1]:9"),
                sa("203.0.113.1:9"),
                sa("169.254.1.1:9"),
            ],
            &own,
            false,
        );
        assert_eq!(got, vec![sa("203.0.113.1:9"), sa("169.254.1.1:9")]);
        assert_eq!(
            filter_remote(&[sa("127.0.0.1:1")], &[], true),
            vec![sa("127.0.0.1:1")]
        );
        let many: Vec<SocketAddr> = (1..=20u16)
            .map(|p| SocketAddr::new("203.0.113.1".parse().unwrap(), p))
            .collect();
        assert_eq!(filter_remote(&many, &[], false).len(), MAX_CANDIDATES);
    }

    #[test]
    fn build_order_and_ports() {
        let l = build_list(
            &[sa("198.51.100.1:0")],
            Some(sa("203.0.113.9:6000")),
            &[
                "192.168.1.5".parse().unwrap(),
                "2001:db8::5".parse().unwrap(),
            ],
            47000,
            None,
        );
        let got: Vec<SocketAddr> = l.as_slice().iter().map(|c| c.socket_addr()).collect();
        assert_eq!(
            got,
            vec![
                sa("198.51.100.1:47000"),
                sa("203.0.113.9:6000"),
                sa("192.168.1.5:47000")
            ]
        );
        let l = build_list(&[], None, &["2001:db8::5".parse().unwrap()], 1, Some(2));
        assert_eq!(l.as_slice()[0].socket_addr(), sa("[2001:db8::5]:2"));
    }

    /// T024 (h): hariç tutulan her aralık (sınırlarıyla) ve kabul edilen genel adresler.
    #[test]
    fn local_v6_class() {
        let ok = |s: &str| local_v6_usable(s.parse().unwrap());
        for good in [
            "2000::1",
            "2001:1::1",
            "2001:db7:ffff::1",
            "2001:db9::1",
            "2003:e1::5",
            "2a02:e0::1",
            "2606:4700::1111",
            "3ffe::1",
            "3fff:1000::1",
        ] {
            assert!(ok(good), "{good}");
        }
        for (bad, why) in [
            ("2001:db8::1", "belgeleme"),
            ("2001:db8:ffff:ffff::1", "belgeleme"),
            ("2001::1", "Teredo"),
            ("2001:0:ffff::1", "Teredo"),
            ("2002::1", "6to4"),
            ("2002:cb00:7107::1", "6to4"),
            ("3fff::1", "belgeleme 3fff::/20"),
            ("3fff:fff:ffff::1", "belgeleme 3fff::/20"),
            ("fe80::1", "bağlantı-yerel"),
            ("febf::1", "bağlantı-yerel"),
            ("fc00::1", "ULA"),
            ("fd12:3456::1", "ULA"),
            ("::1", "döngü"),
            ("::", "belirtilmemiş"),
            ("ff02::1", "çok noktaya yayın"),
            ("ff0e::1", "çok noktaya yayın"),
            ("::ffff:203.0.113.7", "IPv4-eşlemeli"),
            ("64:ff9b::1", "2000::/3 dışı"),
            ("1fff::1", "2000::/3 dışı"),
            ("4000::1", "2000::/3 dışı"),
        ] {
            assert!(!ok(bad), "{bad} ({why})");
        }
    }

    /// T024: `ipv6 = false` hiç IPv6 döndürmez; `true` en çok bir tane, uygun ve sonda; IPv4
    /// kısmı iki çağrıda aynıdır.
    #[test]
    fn local_ips_carry_at_most_one_usable_v6() {
        let off = local_interface_ips(false);
        assert!(off.iter().all(IpAddr::is_ipv4));
        let on = local_interface_ips(true);
        let v6: Vec<&IpAddr> = on.iter().filter(|a| a.is_ipv6()).collect();
        assert!(v6.len() <= 1);
        assert_eq!(on.get(..off.len()), Some(off.as_slice()));
        for ip in v6 {
            let IpAddr::V6(ip) = ip else { unreachable!() };
            assert!(local_v6_usable(*ip));
        }
    }

    #[test]
    fn local_ips_are_usable_and_sent_nothing() {
        // Yalnız rota sorgusu; dönen adresler aday olabilecek türden.
        for ip in local_interface_ips(true) {
            assert!(!matches!(
                classify_ip(ip),
                AddrClass::Loopback | AddrClass::Unusable
            ));
        }
    }
}
