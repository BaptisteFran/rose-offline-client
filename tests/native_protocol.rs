use std::{future::Future, net::Ipv4Addr, time::Duration};

use anyhow::{bail, Context, Result};
use crossbeam_channel::{Receiver, Sender, TryRecvError};
use rose_data::{ItemReference, ItemType, SkillId, StackableItem};
use rose_game_common::{
    components::{EffectivePlayerStats, Inventory, Money},
    data::Password,
    messages::{
        client::ClientMessage,
        server::{PlayerChatChannel, ServerMessage, StaffRole},
        ClientEntityId,
    },
};
use rose_network_common::{Connection, Packet, PacketReader, PacketWriter};
use rose_network_irose::{
    game_client_packets::PacketClientDailyRoulette,
    game_server_packets::{
        PacketServerApplySkillEffect, PacketServerCharacterInventory, PacketServerDailyRoulette,
        PacketServerEffectivePlayerStats, PacketServerGmAnnounce, PacketServerNamedChat,
        PacketServerWhisper, ServerPackets,
    },
    login_client_packets::PacketClientLoginRequest,
    login_server_packets,
    player_audit_packets::{
        PacketClientPlayerAudit, PacketServerPlayerAuditEnabled, PlayerAuditPlatform,
    },
    world_server_packets, ServerPacketCodec, IROSE_112_TABLE,
};
use rose_offline_client::protocol::{irose, ProtocolClient, ServerEndpoint};
use tokio::{
    net::TcpListener,
    sync::mpsc,
    time::{sleep, timeout},
};

const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(5);
const FIXTURE_PASSWORD: &str = "native-protocol-fixture";
const FIXTURE_MD5: &str = "0d9a11fdcbf4783c4d02b32c8415e2c0";
const LOGIN_TOKEN: u32 = 0x1357_2468;
const SEQUENCE_ID: u32 = 0x1020_3040;

async fn tcp_exchange<'a, C, F>(
    codec: &'a ServerPacketCodec,
    make_client: impl FnOnce(
        ServerEndpoint,
        mpsc::UnboundedReceiver<ClientMessage>,
        Sender<ServerMessage>,
    ) -> C,
    script: impl FnOnce(
        Connection<'a>,
        mpsc::UnboundedSender<ClientMessage>,
        Receiver<ServerMessage>,
    ) -> F,
) -> Result<()>
where
    C: ProtocolClient,
    F: Future<Output = Result<()>>,
{
    timeout(EXCHANGE_TIMEOUT, async {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let addr = listener.local_addr()?;
        let endpoint = ServerEndpoint::Tcp {
            host: addr.ip().to_string(),
            port: addr.port(),
        };
        let (requests, client_rx) = mpsc::unbounded_channel();
        let (server_tx, messages) = crossbeam_channel::unbounded();
        let mut client = make_client(endpoint, client_rx, server_tx);
        let peer = async {
            let (socket, _) = listener.accept().await.context("accept fixture client")?;
            script(Connection::new(socket, codec), requests, messages).await
        };

        tokio::select! {
            result = peer => result,
            result = client.run_connection() => {
                result.context("client exited before completing the fixture exchange")?;
                bail!("client exited before completing the fixture exchange");
            }
        }
    })
    .await
    .context("local iROSE exchange timed out")?
}

async fn next_message(messages: &Receiver<ServerMessage>) -> Result<ServerMessage> {
    // The client uses a synchronous channel; don't block the Tokio runtime waiting for it.
    loop {
        match messages.try_recv() {
            Ok(message) => return Ok(message),
            Err(TryRecvError::Empty) => sleep(Duration::from_millis(1)).await,
            Err(error) => return Err(error.into()),
        }
    }
}

async fn expect_connection_success(messages: &Receiver<ServerMessage>) -> Result<()> {
    let message = next_message(messages).await?;
    assert!(
        matches!(
            message,
            ServerMessage::ConnectionRequestSuccess {
                packet_sequence_id: SEQUENCE_ID
            }
        ),
        "expected fixture connection acceptance, got {message:?}"
    );
    Ok(())
}

async fn accept_seeded_client(
    peer: &mut Connection<'_>,
    requests: &mpsc::UnboundedSender<ClientMessage>,
    messages: &Receiver<ServerMessage>,
) -> Result<()> {
    requests.send(ClientMessage::ConnectionRequest {
        login_token: LOGIN_TOKEN,
        password: Password::Md5(FIXTURE_MD5.into()),
    })?;

    // World and game share the 0x70b/0x70c handshake layout.
    let packet = peer
        .read_packet()
        .await
        .context("read seeded connect request")?;
    assert_eq!(packet.command, 0x70b);
    assert_eq!(packet.data.len(), 4 + 32);
    let mut reader = PacketReader::from(&packet);
    assert_eq!(reader.read_u32()?, LOGIN_TOKEN);
    assert_eq!(reader.read_fixed_length_utf8(32)?, FIXTURE_MD5);
    peer.write_packet(Packet::from(&world_server_packets::PacketConnectionReply {
        result: world_server_packets::ConnectResult::Ok,
        packet_sequence_id: SEQUENCE_ID,
        pay_flags: 0,
    }))
    .await?;
    expect_connection_success(messages).await
}

async fn expect_pong(peer: &mut Connection<'_>) -> Result<()> {
    peer.write_packet(PacketWriter::new(0x70d).into()).await?;
    let pong = peer.read_packet().await.context("read heartbeat Pong")?;
    assert_eq!(pong.command, 0x70e);
    assert!(pong.data.is_empty(), "heartbeat Pong must have no payload");
    Ok(())
}

#[tokio::test]
async fn login_uses_default_codec_and_sends_md5() -> Result<()> {
    const USERNAME: &str = "fixture_login";
    let codec = Box::new(ServerPacketCodec::default(&IROSE_112_TABLE));
    tcp_exchange(
        &codec,
        irose::LoginClient::new,
        |mut peer, requests, messages| async move {
            requests.send(ClientMessage::ConnectionRequest {
                login_token: 0,
                password: Password::Plaintext(String::new()),
            })?;
            let connect = peer
                .read_packet()
                .await
                .context("read login connect request")?;
            assert_eq!(connect.command, 0x703);
            assert!(connect.data.is_empty());
            peer.write_packet(Packet::from(&login_server_packets::PacketConnectionReply {
                status: login_server_packets::ConnectionResult::Accepted,
                packet_sequence_id: SEQUENCE_ID,
            }))
            .await?;
            expect_connection_success(&messages).await?;

            requests.send(ClientMessage::LoginRequest {
                username: USERNAME.into(),
                password: Password::Plaintext(FIXTURE_PASSWORD.into()),
            })?;
            let packet = peer.read_packet().await.context("read login request")?;
            assert_eq!(packet.command, 0x708);
            assert_eq!(packet.data.len(), 32 + USERNAME.len() + 1);
            let login = PacketClientLoginRequest::try_from(&packet)?;
            assert_eq!(login.username, USERNAME);
            assert_eq!(login.password_md5, FIXTURE_MD5);

            let servers = vec![(1, String::from("Fixture World"))];
            peer.write_packet(Packet::from(
                &login_server_packets::PacketServerLoginReply {
                    result: login_server_packets::LoginResult::Ok,
                    rights: 0x802,
                    pay_type: 0,
                    servers: servers.clone(),
                },
            ))
            .await?;
            let message = next_message(&messages).await?;
            let ServerMessage::LoginSuccess {
                server_list,
                is_admin,
                is_support,
                account_name,
            } = message
            else {
                bail!("expected LoginSuccess, got {message:?}");
            };
            assert_eq!(server_list, servers);
            assert!(!is_admin);
            assert!(is_support);
            assert!(account_name.is_none());
            Ok(())
        },
    )
    .await
}

#[tokio::test]
async fn world_answers_heartbeat_without_bevy() -> Result<()> {
    const WORLD_SEED: u32 = 0x1234_5678;
    let codec = Box::new(ServerPacketCodec::init(&IROSE_112_TABLE, WORLD_SEED));
    tcp_exchange(
        &codec,
        |endpoint, rx, tx| irose::WorldClient::new(endpoint, WORLD_SEED, rx, tx),
        |mut peer, requests, messages| async move {
            accept_seeded_client(&mut peer, &requests, &messages).await?;
            expect_pong(&mut peer).await
        },
    )
    .await
}

#[tokio::test]
async fn game_receives_initial_inventory_and_answers_heartbeat_without_bevy() -> Result<()> {
    const GAME_SEED: u32 = 0x8765_4321;
    const SLOT: usize = 7;
    let codec = Box::new(ServerPacketCodec::init(&IROSE_112_TABLE, GAME_SEED));
    tcp_exchange(
        &codec,
        |endpoint, rx, tx| irose::GameClient::new(endpoint, GAME_SEED, rx, tx),
        |mut peer, requests, messages| async move {
            accept_seeded_client(&mut peer, &requests, &messages).await?;

            let mut inventory = Inventory {
                money: Money(4_295_000_123),
                ..Default::default()
            };
            let item = StackableItem::new(ItemReference::new(ItemType::Consumable, 42), 7)
                .expect("valid consumable fixture");
            inventory.consumables.slots[SLOT] = Some(item.into());
            let fixture = PacketServerCharacterInventory {
                inventory,
                equipment: Default::default(),
            };
            peer.write_packet(Packet::from(&fixture)).await?;
            expect_pong(&mut peer).await?;

            let message = next_message(&messages).await?;
            let ServerMessage::CharacterDataItems { data } = message else {
                bail!("expected initial CharacterDataItems, got {message:?}");
            };
            assert_eq!(data.inventory.money, fixture.inventory.money);
            assert_eq!(
                data.inventory.consumables.slots,
                fixture.inventory.consumables.slots
            );
            assert!(data.costume.iter_costume_items().next().is_none());
            Ok(())
        },
    )
    .await
}

#[tokio::test]
async fn game_opts_in_to_effective_player_stats_and_decodes_snapshot() -> Result<()> {
    const SEED: u32 = 0x2741_8635;
    let codec = Box::new(ServerPacketCodec::init(&IROSE_112_TABLE, SEED));
    tcp_exchange(
        &codec,
        |endpoint, rx, tx| irose::GameClient::new(endpoint, SEED, rx, tx),
        |mut peer, requests, messages| async move {
            accept_seeded_client(&mut peer, &requests, &messages).await?;

            requests.send(ClientMessage::JoinZoneRequest)?;
            let request = peer.read_packet().await.context("read join zone request")?;
            assert_eq!(request.command, 0x753);
            assert_eq!(request.data.as_ref(), &[0, 0, 0, 1, 1]);

            let entity_id = ClientEntityId(0x1234);
            let expected = EffectivePlayerStats {
                strength: 10,
                dexterity: 11,
                intelligence: 12,
                concentration: 13,
                charm: 14,
                sense: 15,
                max_health: 70_000,
                max_mana: 20_000,
                attack_power: 155,
                hit: 87,
                critical: 19,
                attack_speed: -12,
                defence: -5,
                resistance: 52,
                avoid: 61,
                move_speed: 749.25,
                run_speed: 423.5,
                vehicle_move_speed: 682.75,
                attack_range: 136,
                max_weight: 4_200,
                max_summon_points: 8,
                save_mana: 4,
                additional_health_recovery: 6,
                additional_mana_recovery: 3,
            };
            let packet = Packet::from(&PacketServerEffectivePlayerStats {
                entity_id,
                stats: expected,
            });
            assert_eq!(packet.command, 0x7f5);
            peer.write_packet(packet).await?;

            let message = next_message(&messages).await?;
            let ServerMessage::EffectivePlayerStats {
                entity_id: actual_entity_id,
                stats,
            } = message
            else {
                bail!("expected EffectivePlayerStats, got {message:?}");
            };
            assert_eq!(actual_entity_id, entity_id);
            assert_eq!(stats, expected);
            Ok(())
        },
    )
    .await
}

#[tokio::test]
async fn game_sends_local_actions_only_after_audit_negotiation() -> Result<()> {
    const SEED: u32 = 0x2741_8635;
    let codec = Box::new(ServerPacketCodec::init(&IROSE_112_TABLE, SEED));
    tcp_exchange(
        &codec,
        |endpoint, rx, tx| irose::GameClient::new(endpoint, SEED, rx, tx),
        |mut peer, requests, messages| async move {
            accept_seeded_client(&mut peer, &requests, &messages).await?;

            let actions = vec![
                "dialog_open.inventory".to_string(),
                "target.select".to_string(),
            ];
            requests.send(ClientMessage::PlayerAudit {
                actions: actions.clone(),
            })?;
            requests.send(ClientMessage::JoinZoneRequest)?;
            let join = peer.read_packet().await.context("read join zone request")?;
            assert_eq!(join.command, 0x753);
            assert_eq!(join.data.as_ref(), &[0, 0, 0, 1, 1]);

            peer.write_packet(Packet::from(&PacketServerPlayerAuditEnabled))
                .await?;
            expect_pong(&mut peer).await?;
            requests.send(ClientMessage::PlayerAudit {
                actions: actions.clone(),
            })?;
            let report = peer
                .read_packet()
                .await
                .context("read player audit report")?;
            let report = PacketClientPlayerAudit::try_from(&report)?;
            assert_eq!(report.platform, PlayerAuditPlatform::Native);
            assert_eq!(report.actions, actions);
            Ok(())
        },
    )
    .await
}

#[tokio::test]
async fn game_routes_player_chat_and_preserves_server_whispers() -> Result<()> {
    const SEED: u32 = 0x68b4_0201;
    let codec = Box::new(ServerPacketCodec::init(&IROSE_112_TABLE, SEED));
    tcp_exchange(
        &codec,
        |endpoint, rx, tx| irose::GameClient::new(endpoint, SEED, rx, tx),
        |mut peer, requests, messages| async move {
            accept_seeded_client(&mut peer, &requests, &messages).await?;

            peer.write_packet(Packet::from(&PacketServerNamedChat {
                command: ServerPackets::ClanChat,
                name: "Iris",
                text: "Salut !",
                staff_role: Some(StaffRole::Support),
            }))
            .await?;
            assert!(matches!(
                next_message(&messages).await?,
                ServerMessage::PlayerChat {
                    channel: PlayerChatChannel::Clan,
                    staff_role: Some(StaffRole::Support),
                    name,
                    text,
                } if name == "Iris" && text == "Salut !"
            ));

            peer.write_packet(Packet::from(&PacketServerWhisper {
                from: "SERVER",
                text: "NOEXP|Experience gain disabled.",
            }))
            .await?;
            assert!(matches!(
                next_message(&messages).await?,
                ServerMessage::Whisper { from, text }
                    if from == "SERVER" && text == "NOEXP|Experience gain disabled."
            ));
            Ok(())
        },
    )
    .await
}

#[tokio::test]
async fn game_routes_immediate_and_ordinary_skill_effects() -> Result<()> {
    const SEED: u32 = 0x2741_8635;
    let codec = Box::new(ServerPacketCodec::init(&IROSE_112_TABLE, SEED));
    tcp_exchange(
        &codec,
        |endpoint, rx, tx| irose::GameClient::new(endpoint, SEED, rx, tx),
        |mut peer, requests, messages| async move {
            accept_seeded_client(&mut peer, &requests, &messages).await?;
            for immediate in [false, true] {
                peer.write_packet(Packet::from(&PacketServerApplySkillEffect {
                    entity_id: ClientEntityId(42),
                    caster_entity_id: ClientEntityId(42),
                    caster_intelligence: 0x155,
                    skill_id: SkillId::new(3108).unwrap(),
                    effect_success: [true, true],
                    is_immediate: immediate,
                }))
                .await?;
                assert!(matches!(
                    next_message(&messages).await?,
                    ServerMessage::ApplySkillEffect {
                        entity_id: ClientEntityId(42), skill_id, effect_success: [true, true],
                        is_immediate, ..
                    } if skill_id.get() == 3108 && is_immediate == immediate
                ));
            }
            Ok(())
        },
    )
    .await
}

#[tokio::test]
async fn game_routes_rosebrowser_roulette_and_announcements() -> Result<()> {
    const SEED: u32 = 0x2741_8635;
    let codec = Box::new(ServerPacketCodec::init(&IROSE_112_TABLE, SEED));
    tcp_exchange(
        &codec,
        |endpoint, rx, tx| irose::GameClient::new(endpoint, SEED, rx, tx),
        |mut peer, requests, messages| async move {
            accept_seeded_client(&mut peer, &requests, &messages).await?;

            requests.send(ClientMessage::DailyRouletteStatusRequest)?;
            let request = peer.read_packet().await?;
            assert!(matches!(
                PacketClientDailyRoulette::try_from(&request)?,
                PacketClientDailyRoulette::StatusRequest
            ));
            peer.write_packet(Packet::from(&PacketServerDailyRoulette::Status {
                available: true,
                seconds_until_reset: 120,
                union_eligible: false,
                prizes: &[],
            }))
            .await?;
            assert!(matches!(
                next_message(&messages).await?,
                ServerMessage::DailyRouletteStatus {
                    available: true,
                    seconds_until_reset: 120,
                    union_eligible: false,
                    ..
                }
            ));

            requests.send(ClientMessage::DailyRouletteSpin)?;
            let request = peer.read_packet().await?;
            assert!(matches!(
                PacketClientDailyRoulette::try_from(&request)?,
                PacketClientDailyRoulette::Spin
            ));
            let reels = [0; rose_data::ROULETTE_REEL_COUNT];
            peer.write_packet(Packet::from(&PacketServerDailyRoulette::Result {
                reels,
                prize: None,
                seconds_until_reset: 100,
                mall_points: 321,
            }))
            .await?;
            assert!(
                matches!(next_message(&messages).await?, ServerMessage::DailyRouletteResult {
                prize: None, mall_points: 321, reels: actual, ..
            } if actual == reels)
            );

            peer.write_packet(Packet::from(&PacketServerGmAnnounce {
                name: "Tip",
                text: "Repair worn gear.",
            }))
            .await?;
            assert!(
                matches!(next_message(&messages).await?, ServerMessage::AnnounceChat {
                name: Some(name), text
            } if name == "Tip" && text == "Repair worn gear.")
            );
            Ok(())
        },
    )
    .await
}
