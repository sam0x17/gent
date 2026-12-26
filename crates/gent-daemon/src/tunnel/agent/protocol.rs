//! SSH agent operations used by OpenSSH for public-key authentication.
//! Leave signature creation, confirmation and destination restrictions to
//! the user's agent. Never expose its administration or provider-loading API.
use super::*;

const IDENTITIES: u8 = 11;
const SIGN: u8 = 13;
const EXTENSION: u8 = 27;
const FAILURE: u8 = 5;
const MAX_PACKET: usize = 256 * 1024;

fn string<'a>(input: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (size, bytes) = input.split_first_chunk::<4>()?;
    let (data, rest) = bytes.split_at_checked(u32::from_be_bytes(*size) as usize)?;
    *input = rest;
    Some(data)
}

fn allowed(packet: &[u8]) -> Option<u8> {
    let (&op, mut body) = packet.split_first()?;
    match op {
        IDENTITIES if body.is_empty() => Some(op),
        EXTENSION if string(&mut body)? == b"session-bind@openssh.com" => {
            string(&mut body)?;
            string(&mut body)?;
            string(&mut body)?;
            matches!(body, [0] | [1]).then_some(op)
        }
        SIGN => {
            let key = string(&mut body)?;
            let mut data = string(&mut body)?;
            // SSH user authentication (RFC 4252 section 7), including
            // OpenSSH's host-bound variant. Reject unrelated signing uses.
            if body.len() != 4 || string(&mut data)?.is_empty() {
                return None;
            }
            data = data.strip_prefix(&[50])?;
            string(&mut data)?;
            if string(&mut data)? != b"ssh-connection" {
                return None;
            }
            let method = string(&mut data)?;
            data = data.strip_prefix(&[1])?;
            string(&mut data)?;
            if string(&mut data)? != key {
                return None;
            }
            match method {
                b"publickey" => {}
                b"publickey-hostbound-v00@openssh.com" => {
                    string(&mut data)?;
                }
                _ => return None,
            }
            data.is_empty().then_some(op)
        }
        _ => None,
    }
}

async fn read(stream: &mut (impl AsyncRead + Unpin)) -> Result<Vec<u8>> {
    let size = stream.read_u32().await? as usize;
    ensure!(
        (1..=MAX_PACKET).contains(&size),
        "invalid agent packet size"
    );
    let mut bytes = vec![0; size];
    stream.read_exact(&mut bytes).await?;
    Ok(bytes)
}

async fn write(stream: &mut (impl AsyncWrite + Unpin), packet: &[u8]) -> Result<()> {
    stream.write_u32(packet.len() as u32).await?;
    stream.write_all(packet).await?;
    stream.flush().await?;
    Ok(())
}

pub(super) async fn serve(
    mut channel: impl AsyncRead + AsyncWrite + Unpin,
    mut local: UnixStream,
) -> Result<()> {
    loop {
        let request = read(&mut channel).await?;
        let Some(op) = allowed(&request) else {
            write(&mut channel, &[FAILURE]).await?;
            continue;
        };
        let reply = timeout(Duration::from_secs(120), async {
            write(&mut local, &request).await?;
            read(&mut local).await
        })
        .await??;
        ensure!(
            matches!(
                (op, reply[0]),
                (_, FAILURE) | (IDENTITIES, 12) | (SIGN, 14) | (EXTENSION, 6 | 28)
            ),
            "unexpected agent response"
        );
        write(&mut channel, &reply).await?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(value: &[u8]) -> Vec<u8> {
        let mut buf = (value.len() as u32).to_be_bytes().to_vec();
        buf.extend(value);
        buf
    }

    #[test]
    fn tunnel_agent_limits_operations_to_ssh_authentication() {
        assert_eq!(allowed(&[IDENTITIES]), Some(IDENTITIES));
        let key = field(b"test-public-key");
        let mut bind = vec![EXTENSION];
        bind.extend(field(b"session-bind@openssh.com"));
        bind.extend(&key);
        bind.extend(field(b"session"));
        bind.extend(field(b"test-binding"));
        bind.push(0);
        assert_eq!(allowed(&bind), Some(EXTENSION));
        for method in ["publickey", "publickey-hostbound-v00@openssh.com"] {
            let mut request = field(b"session");
            request.push(50);
            request.extend(field(b"test-user"));
            request.extend(field(b"ssh-connection"));
            request.extend(field(method.as_bytes()));
            request.push(1);
            request.extend(field(b"ssh-ed25519"));
            request.extend(&key);
            if method != "publickey" {
                request.extend(field(b"host-key"))
            }
            let packet = [&[SIGN][..], &key, &field(&request), &[0; 4]].concat();
            assert_eq!(allowed(&packet), Some(SIGN));
            assert_eq!(allowed(&packet[..packet.len() - 1]), None);
        }
        assert_eq!(
            allowed(&[&[SIGN][..], &key, &field(b"other use"), &[0; 4]].concat()),
            None
        );
        for op in [17, 18, 19, 20, 21, 22, 23, 25, 26, 27] {
            assert_eq!(allowed(&[op]), None);
        }
    }
}
