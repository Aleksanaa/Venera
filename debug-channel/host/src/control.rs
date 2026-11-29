use crate::store::Result;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    time::{Duration, Instant},
};
use venera_debug_protocol::{DEFAULT_MAX_LINE_BYTES, client::Client, v1};

pub(super) fn call(
    control: &Path,
    id: &str,
    method: &str,
    params: Value,
    incomplete_error: &'static str,
) -> Result<(String, Value)> {
    let mut stream = UnixStream::connect(control)?;
    stream.set_read_timeout(Some(Duration::from_secs(if method == "system.info.get" {
        50
    } else {
        8
    })))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    stream.write_all(&request_bytes(id, method, params)?)?;
    let mut line = String::new();
    BufReader::new(stream)
        .take((DEFAULT_MAX_LINE_BYTES + 1) as u64)
        .read_line(&mut line)?;
    if !line.ends_with('\n') {
        return Err(incomplete_error.into());
    }
    let response: Value = serde_json::from_str(&line)?;
    Ok((line, response))
}

fn request_bytes(id: &str, method: &str, params: Value) -> Result<Vec<u8>> {
    let mut bytes =
        serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub(super) fn outcome(message: &str, code: &str) -> v1::RpcError {
    v1::RpcError {
        code: -32000,
        message: message.into(),
        data: Some(json!({"code":code,"message":message})),
    }
}

fn host_endpoint() -> v1::EndpointInfo {
    v1::EndpointInfo::new(v1::EndpointRole::Host, env!("CARGO_PKG_VERSION"))
}

fn encode_value(value: &Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(value).expect("JSON value");
    bytes.push(b'\n');
    bytes
}

pub(super) fn error_bytes(id: v1::RpcId, error: v1::RpcError) -> Vec<u8> {
    encode_value(
        &serde_json::to_value(v1::RpcResponse::Error {
            jsonrpc: v1::Version::V2,
            id,
            error,
        })
        .unwrap(),
    )
}

enum ControlInput {
    LocalConnection { id: Option<v1::RpcId> },
    Packet(v1::RpcPacket),
}

fn decode_local_connection(
    bytes: &[u8],
) -> Option<std::result::Result<Option<v1::RpcId>, (v1::RpcId, v1::RpcError)>> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    let object = value.as_object()?;
    if object.get("method")?.as_str()? != "connection.get" {
        return None;
    }
    if value["jsonrpc"] != "2.0" || object.contains_key("result") || object.contains_key("error") {
        return Some(Err((
            v1::RpcId::Null,
            v1::RpcError::new(-32600, "Invalid Request"),
        )));
    }
    let id = match object.get("id") {
        None => None,
        Some(raw) => match serde_json::from_value::<v1::RpcId>(raw.clone()) {
            Ok(id) => Some(id),
            Err(_) => {
                return Some(Err((
                    v1::RpcId::Null,
                    v1::RpcError::new(-32600, "Invalid Request"),
                )));
            }
        },
    };
    let params = object.get("params").cloned().unwrap_or_else(|| json!({}));
    if !params.is_object() || serde_json::from_value::<v1::Empty>(params).is_err() {
        return Some(match id {
            Some(id) => Err((id, v1::RpcError::new(-32602, "Invalid params"))),
            None => Ok(None),
        });
    }
    Some(Ok(id))
}

pub(super) struct Pending {
    client: UnixStream,
    framer: v1::JsonlFramer,
    batch: Option<v1::RpcBatch>,
    pub slot: Option<v1::Correlation>,
    pub id: Option<String>,
    pub method: Option<v1::Method>,
    pub since: Instant,
    pub response: Option<Vec<u8>>,
    response_offset: usize,
}

impl Pending {
    pub fn new(client: UnixStream) -> Self {
        Self {
            client,
            framer: Default::default(),
            batch: None,
            slot: None,
            id: None,
            method: None,
            since: Instant::now(),
            response: None,
            response_offset: 0,
        }
    }

    pub fn finish(&mut self, result: v1::RpcResult<Value>) {
        if let (Some(batch), Some(slot)) = (&mut self.batch, self.slot.take()) {
            let _ = batch.complete(slot, result);
        }
        self.flush_batch();
    }

    fn flush_batch(&mut self) {
        if let Some(value) = self.batch.as_mut().and_then(v1::RpcBatch::take_response) {
            self.response = Some(encode_value(&value));
        }
    }

    pub fn poll(
        &mut self,
        busy: bool,
        connection: impl FnOnce(&Client) -> Value,
        client: &mut Client,
    ) -> Result<()> {
        let Some(input) = self.read_input() else {
            return Ok(());
        };
        match input {
            ControlInput::LocalConnection { id: Some(id) } => {
                let value = serde_json::to_value(v1::RpcResponse::Success {
                    jsonrpc: v1::Version::V2,
                    id,
                    result: connection(client),
                })?;
                self.response = Some(encode_value(&value));
            }
            ControlInput::LocalConnection { id: None } => {
                self.response = Some(Vec::new());
            }
            ControlInput::Packet(packet) => self.apply_packet(packet, busy, client)?,
        }
        Ok(())
    }

    fn read_input(&mut self) -> Option<ControlInput> {
        let mut bytes = [0; 4096];
        match self.client.read(&mut bytes) {
            Ok(0) => {
                self.response = Some(error_bytes(
                    v1::RpcId::Null,
                    v1::RpcError::new(-32600, "Incomplete request"),
                ))
            }
            Ok(n) => {
                for frame in self.framer.push(&bytes[..n]) {
                    match frame {
                        Err(error) => self.response = Some(error_bytes(v1::RpcId::Null, error)),
                        Ok(frame) => {
                            if let Some(local) = decode_local_connection(frame.bytes()) {
                                match local {
                                    Ok(id) => return Some(ControlInput::LocalConnection { id }),
                                    Err((id, error)) => {
                                        self.response = Some(error_bytes(id, error));
                                        return None;
                                    }
                                }
                            }
                            return Some(ControlInput::Packet(v1::RpcPacket::decode(
                                frame.bytes(),
                                v1::Receiver::Guest,
                            )));
                        }
                    }
                }
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => (),
            Err(_) => {
                self.response = Some(error_bytes(
                    v1::RpcId::Null,
                    v1::RpcError::new(-32600, "Control connection interrupted"),
                ))
            }
        }
        None
    }

    fn apply_packet(
        &mut self,
        packet: v1::RpcPacket,
        busy: bool,
        client: &mut Client,
    ) -> Result<()> {
        self.batch = Some(packet.batch);
        for item in packet.items {
            if let v1::PacketItem::Request(request) = item {
                let method = v1::Method::from_name(request.incoming.method()).unwrap();
                let Some(slot) = request.correlation else {
                    continue;
                };
                let immediate = if method == v1::Method::EndpointInfo {
                    Some(Ok(serde_json::to_value(host_endpoint())?))
                } else if busy || self.id.is_some() {
                    Some(Err(outcome(
                        "Another control request is in progress; query status before retrying",
                        "busy",
                    )))
                } else {
                    client.require(method).err().map(Err)
                };
                if let Some(result) = immediate {
                    let _ = self.batch.as_mut().unwrap().complete(slot, result);
                    continue;
                }
                let params = match request.incoming {
                    v1::Incoming::FilterSet { params, .. } => serde_json::to_value(params)?,
                    v1::Incoming::ForwardingSet { params, .. } => serde_json::to_value(params)?,
                    v1::Incoming::HistoryRead { params, .. } => serde_json::to_value(params)?,
                    v1::Incoming::HistoryAck { params, .. } => serde_json::to_value(params)?,
                    _ => json!({}),
                };
                let id = match client.request(method, params) {
                    Ok(id) => id,
                    Err(error) => {
                        let _ = self.batch.as_mut().unwrap().complete(slot, Err(error));
                        continue;
                    }
                };
                self.id = Some(id);
                self.method = Some(method);
                self.slot = Some(slot);
                self.since = Instant::now();
            }
        }
        self.flush_batch();
        if self.batch.as_ref().is_some_and(v1::RpcBatch::is_complete) && self.response.is_none() {
            self.response = Some(Vec::new());
        }
        Ok(())
    }

    pub fn write_response(&mut self) -> bool {
        let Some(bytes) = self.response.as_ref() else {
            return false;
        };
        match self.client.write(&bytes[self.response_offset..]) {
            Ok(0) => true,
            Ok(n) => {
                self.response_offset += n;
                self.response_offset == bytes.len()
            }
            Err(e) => e.kind() != ErrorKind::WouldBlock,
        }
    }
}
