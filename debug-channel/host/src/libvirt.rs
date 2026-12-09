use crate::transport::{Connector, Stream, VsockConnector};
use libvirt_pure::{
    AuthType, ConnectListAllDomainsArgs, ConnectOpenArgs, Connection, DomainGetStateArgs,
    DomainGetXmlDescArgs, DomainLookupByNameArgs, DomainLookupByUuidArgs, FixedOpaque16,
    GeneratedClient, LibvirtClient, LibvirtRpc, NonnullDomain,
};
use std::{future::Future, io, time::{Duration, Instant}};

const SOCKET: &str = "/run/libvirt/libvirt-sock-ro";
const VIR_CONNECT_RO: u32 = 1;

fn query<T>(future: impl Future<Output = io::Result<T>>) -> io::Result<T> {
    query_with_timeout(Duration::from_secs(10), future)
}

// Scope the crate's background socket task to one query, including failed handshakes.
fn query_with_timeout<T>(
    timeout: Duration,
    future: impl Future<Output = io::Result<T>>,
) -> io::Result<T> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            tokio::time::timeout(timeout, future)
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "libvirt query timed out"))?
        })
}

async fn open() -> io::Result<LibvirtClient> {
    let rpc = LibvirtClient::new(
        Connection::connect_unix(SOCKET)
            .await
            .map_err(|e| io::Error::other(format!("connecting to {SOCKET}: {e}")))?,
    );
    let auth = rpc.auth_list().await.map_err(io::Error::other)?.types;
    match auth.first() {
        None | Some(AuthType::AuthNone) => (),
        Some(AuthType::AuthPolkit) => {
            if rpc.auth_polkit().await.map_err(io::Error::other)?.complete != 1 {
                return Err(io::Error::other("libvirt polkit authentication incomplete"));
            }
        }
        Some(method) => {
            return Err(io::Error::other(format!(
                "unsupported libvirt authentication: {method:?}"
            )))
        }
    }
    rpc.connect_open(ConnectOpenArgs {
        name: Some("qemu:///system".into()),
        flags: VIR_CONNECT_RO,
    })
    .await
    .map_err(io::Error::other)?;
    Ok(rpc)
}

pub fn resolve(name: &str) -> io::Result<FixedOpaque16> {
    query(async { lookup(&open().await?, name).await })
}

async fn lookup(rpc: &GeneratedClient<impl LibvirtRpc>, name: &str) -> io::Result<FixedOpaque16> {
    Ok(rpc
        .domain_lookup_by_name(DomainLookupByNameArgs { name: name.into() })
        .await
        .map_err(|e| io::Error::other(format!("looking up libvirt domain {name}: {e:?}")))?
        .dom
        .uuid)
}

fn xml_cid(xml: &str, uuid: FixedOpaque16) -> io::Result<Option<u32>> {
    let doc = roxmltree::Document::parse(xml).map_err(io::Error::other)?;
    let root = doc.root_element();
    if root.tag_name() != "domain".into() || root.attribute("id").is_none() {
        return Ok(None);
    }
    let mut node = root;
    for tag in ["devices", "vsock", "cid"] {
        let Some(child) = node
            .children()
            .find(|n| n.is_element() && n.tag_name() == tag.into())
        else {
            return Ok(None);
        };
        node = child;
    }
    node.attribute("address")
        .map(|s| {
            s.parse::<u32>()
                .ok()
                .filter(|n| (3..u32::MAX).contains(n))
                .ok_or_else(|| io::Error::other(format!("invalid live vsock CID for {uuid}")))
        })
        .transpose()
}

async fn domain_cid(
    rpc: &GeneratedClient<impl LibvirtRpc>,
    dom: NonnullDomain,
) -> io::Result<Option<u32>> {
    let uuid = dom.uuid;
    let xml = rpc
        .domain_get_xml_desc(DomainGetXmlDescArgs { dom, flags: 0 })
        .await
        .map_err(io::Error::other)?
        .xml;
    xml_cid(&xml, uuid)
}

async fn live_cid(
    rpc: &GeneratedClient<impl LibvirtRpc>,
    uuid: FixedOpaque16,
) -> io::Result<Option<u32>> {
    let dom = rpc
        .domain_lookup_by_uuid(DomainLookupByUuidArgs { uuid })
        .await
        .map_err(io::Error::other)?
        .dom;
    domain_cid(rpc, dom).await
}

fn row(name: &str, state: i32, cid: Option<u32>) -> String {
    let state = match state {
        0 => "no state",
        1 => "running",
        2 => "idle",
        3 => "paused",
        4 => "in shutdown",
        5 => "shut off",
        6 => "crashed",
        7 => "pmsuspended",
        _ => "unknown",
    };
    let vsock = cid.map_or_else(|| "unavailable".into(), |cid| format!("CID {cid}"));
    format!("{name}\t{state}\t{vsock}")
}

pub fn list() -> io::Result<()> {
    query(async {
        let rpc = open().await?;
        let mut domains = rpc
            .connect_list_all_domains(ConnectListAllDomainsArgs {
                need_results: 1,
                flags: 0,
            })
            .await
            .map_err(io::Error::other)?
            .domains;
        domains.sort_by_key(|dom| (dom.id < 0, dom.id, dom.name.to_lowercase()));
        println!("NAME\tSTATE\tVSOCK");
        for dom in domains {
            let state = rpc
                .domain_get_state(DomainGetStateArgs {
                    dom: dom.clone(),
                    flags: 0,
                })
                .await
                .map_err(io::Error::other)?
                .state;
            let name = dom.name.clone();
            println!("{}", row(&name, state, domain_cid(&rpc, dom).await?));
        }
        Ok(())
    })
}

pub enum Target {
    Domain {
        name: String,
        uuid: FixedOpaque16,
        port: u32,
    },
    Direct(VsockConnector),
}

impl Connector for Target {
    fn target(&self) -> Option<String> {
        Some(match self {
            Self::Direct(vsock) => vsock.description(),
            Self::Domain { name, port, .. } => format!("{name}:{port}"),
        })
    }

    fn connect(&mut self, timeout: Duration) -> io::Result<Box<dyn Stream>> {
        match self {
            Self::Direct(vsock) => vsock.connect(timeout),
            Self::Domain { uuid, port, .. } => {
                let deadline = Instant::now() + timeout;
                let cid = query_with_timeout(timeout, async { live_cid(&open().await?, *uuid).await })?
                    .ok_or_else(|| io::Error::other(format!("no live vsock CID for {uuid}")))?;
                let remaining = deadline
                    .checked_duration_since(Instant::now())
                    .ok_or(io::ErrorKind::TimedOut)?;
                VsockConnector::new(cid, *port)?.connect(remaining)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use libvirt_pure::{
        DomainGetXmlDescRet, DomainLookupByNameRet, DomainLookupByUuidRet, Procedure, RpcError,
    };

    #[test]
    fn pending_query_reports_timeout() {
        let error = query_with_timeout(Duration::ZERO, std::future::pending::<io::Result<()>>())
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    struct Snapshot(Vec<(NonnullDomain, u32)>);
    impl LibvirtRpc for Snapshot {
        async fn rpc_call(&self, procedure: u32, args: Vec<u8>) -> Result<Vec<u8>, RpcError> {
            if procedure == Procedure::ProcDomainLookupByName as u32 {
                let args: DomainLookupByNameArgs = libvirt_xdr::from_bytes(&args).unwrap();
                let (dom, _) = self
                    .0
                    .iter()
                    .find(|(dom, _)| dom.name == args.name)
                    .unwrap();
                Ok(libvirt_xdr::to_bytes(&DomainLookupByNameRet { dom: dom.clone() }).unwrap())
            } else if procedure == Procedure::ProcDomainLookupByUuid as u32 {
                let args: DomainLookupByUuidArgs = libvirt_xdr::from_bytes(&args).unwrap();
                let (dom, _) = self
                    .0
                    .iter()
                    .find(|(dom, _)| dom.uuid == args.uuid)
                    .unwrap();
                Ok(libvirt_xdr::to_bytes(&DomainLookupByUuidRet { dom: dom.clone() }).unwrap())
            } else if procedure == Procedure::ProcDomainGetXmlDesc as u32 {
                let args: DomainGetXmlDescArgs = libvirt_xdr::from_bytes(&args).unwrap();
                let (_, cid) = self.0.iter().find(|(dom, _)| *dom == args.dom).unwrap();
                let xml = format!("<domain id='5'><devices><vsock><cid address='{cid}'/></vsock></devices></domain>");
                Ok(libvirt_xdr::to_bytes(&DomainGetXmlDescRet { xml }).unwrap())
            } else {
                panic!("unexpected procedure: {procedure}")
            }
        }
    }

    #[tokio::test]
    async fn numeric_name_keeps_its_identity_and_refreshes_its_cid() {
        let guest = NonnullDomain {
            name: "73".into(),
            uuid: FixedOpaque16([0x11; 16]),
            id: 5,
        };
        let before = GeneratedClient::new(Snapshot(vec![(guest.clone(), 51)]));
        let uuid = lookup(&before, "73").await.unwrap();
        assert_eq!(uuid.to_string(), "11111111-1111-1111-1111-111111111111");
        assert_eq!(live_cid(&before, uuid).await.unwrap(), Some(51));
        let after = GeneratedClient::new(Snapshot(vec![
            (
                NonnullDomain {
                    name: "renamed".into(),
                    ..guest.clone()
                },
                87,
            ),
            (
                NonnullDomain {
                    uuid: FixedOpaque16([0x22; 16]),
                    id: 7,
                    ..guest
                },
                51,
            ),
        ]));
        assert_eq!(live_cid(&after, uuid).await.unwrap(), Some(87));
    }

    #[test]
    fn listing_reports_runtime_addresses() {
        let uuid = FixedOpaque16::default();
        let xml="<domain id='7'><metadata><vsock><cid address='9'/></vsock></metadata><devices><vsock><cid address='51'/></vsock></devices></domain>";
        assert_eq!(
            row("73", 1, xml_cid(xml, uuid).unwrap()),
            "73\trunning\tCID 51"
        );
        assert_eq!(
            row(
                "Build guest",
                5,
                xml_cid(&xml.replace(" id='7'", ""), uuid).unwrap()
            ),
            "Build guest\tshut off\tunavailable"
        );
        assert_eq!(
            xml_cid(
                &xml.replace("<vsock>", "<other>")
                    .replace("</vsock>", "</other>"),
                uuid
            )
            .unwrap(),
            None
        );
        for address in ["2", "4294967295", "abc"] {
            assert!(xml_cid(&xml.replace("'51'", &format!("'{address}'")), uuid).is_err());
        }
    }
}
