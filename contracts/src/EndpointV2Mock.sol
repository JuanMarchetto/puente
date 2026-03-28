// SPDX-License-Identifier: MIT
pragma solidity ^0.8.22;

/// @title ILayerZeroReceiver — the interface OApps implement to receive messages.
interface ILayerZeroReceiver {
    struct Origin {
        uint32 srcEid;
        bytes32 sender;
        uint64 nonce;
    }

    function lzReceive(
        Origin calldata _origin,
        bytes32 _guid,
        bytes calldata _message,
        address _executor,
        bytes calldata _extraData
    ) external payable;
}

/// @title EndpointV2Mock — LayerZero V2 Endpoint mock for local testing.
/// @notice Deployed on Anvil by Puente. Emits PacketSent on send() and
///         forwards lzReceive calls to the destination OApp (like the real Executor→Endpoint flow).
contract EndpointV2Mock {
    // ───── Types ─────

    struct MessagingParams {
        uint32 dstEid;
        bytes32 receiver;
        bytes message;
        bytes options;
        bool payInLzToken;
    }

    struct MessagingFee {
        uint256 nativeFee;
        uint256 lzTokenFee;
    }

    struct MessagingReceipt {
        bytes32 guid;
        uint64 nonce;
        MessagingFee fee;
    }

    struct Origin {
        uint32 srcEid;
        bytes32 sender;
        uint64 nonce;
    }

    // ───── Events ─────

    event PacketSent(bytes encodedPayload, bytes options, address sendLibrary);
    event PacketDelivered(uint32 srcEid, bytes32 sender, uint64 nonce, address receiver);
    event LzReceiveReverted(address receiver, bytes reason);

    // ───── State ─────

    uint32 public immutable eid;
    uint256 public quoteFee;

    /// Outbound nonce per (sender, dstEid, receiver).
    mapping(address => mapping(uint32 => mapping(bytes32 => uint64))) public outboundNonce;

    /// Inbound nonce per (receiver, srcEid, sender).
    mapping(address => mapping(uint32 => mapping(bytes32 => uint64))) public inboundNonce;

    /// Delegates who can receive on behalf of an OApp.
    mapping(address => address) public delegates;

    // ───── Constructor ─────

    constructor(uint32 _eid) {
        eid = _eid;
        quoteFee = 0.001 ether;
    }

    // ───── Admin ─────

    function setQuoteFee(uint256 _fee) external {
        quoteFee = _fee;
    }

    // ───── Endpoint Interface: quote ─────

    function quote(
        MessagingParams calldata /*_params*/,
        address /*_sender*/
    ) external view returns (MessagingFee memory) {
        return MessagingFee({nativeFee: quoteFee, lzTokenFee: 0});
    }

    // ───── Endpoint Interface: send ─────

    function send(
        MessagingParams calldata _params,
        address _refundAddress
    ) external payable returns (MessagingReceipt memory) {
        require(msg.value >= quoteFee, "insufficient fee");

        // Increment outbound nonce
        uint64 nonce = ++outboundNonce[msg.sender][_params.dstEid][_params.receiver];

        // Compute GUID: keccak256(nonce || srcEid || sender || dstEid || receiver)
        bytes32 guid = keccak256(abi.encodePacked(
            nonce,
            eid,
            bytes32(uint256(uint160(msg.sender))),
            _params.dstEid,
            _params.receiver
        ));

        // Encode the LZ V2 packet (big-endian, matching the on-wire format)
        bytes memory encodedPayload = abi.encodePacked(
            nonce,           // uint64 (8 bytes BE)
            eid,             // uint32 (4 bytes BE)
            bytes32(uint256(uint160(msg.sender))), // sender (32 bytes)
            _params.dstEid,  // uint32 (4 bytes BE)
            _params.receiver,// bytes32 (32 bytes)
            guid,            // bytes32 (32 bytes)
            _params.message  // bytes (variable)
        );

        emit PacketSent(encodedPayload, _params.options, address(this));

        // Refund excess fee
        uint256 excess = msg.value - quoteFee;
        if (excess > 0) {
            (bool ok, ) = _refundAddress.call{value: excess}("");
            require(ok, "refund failed");
        }

        return MessagingReceipt({
            guid: guid,
            nonce: nonce,
            fee: MessagingFee({nativeFee: quoteFee, lzTokenFee: 0})
        });
    }

    // ───── Endpoint Interface: lzReceive (called by relay / Executor) ─────

    /// @notice Delivers a cross-chain message to the destination OApp.
    /// @dev Matches the real LZ V2 flow: Executor → Endpoint.lzReceive → OApp.lzReceive
    /// @param _receiver The OApp address that should receive the message.
    /// @param _srcEid Source endpoint ID.
    /// @param _sender Sender address on the source chain (bytes32).
    /// @param _nonce Message nonce (must be sequential per receiver+srcEid+sender).
    /// @param _guid Global unique identifier for the message.
    /// @param _message The message payload to deliver to the OApp.
    function lzReceive(
        address _receiver,
        uint32 _srcEid,
        bytes32 _sender,
        uint64 _nonce,
        bytes32 _guid,
        bytes calldata _message
    ) external {
        // Verify sequential nonce per (receiver, srcEid, sender)
        uint64 expectedNonce = inboundNonce[_receiver][_srcEid][_sender] + 1;
        require(_nonce == expectedNonce, "invalid nonce");
        inboundNonce[_receiver][_srcEid][_sender] = _nonce;

        // Build the Origin struct for the OApp
        ILayerZeroReceiver.Origin memory origin = ILayerZeroReceiver.Origin({
            srcEid: _srcEid,
            sender: _sender,
            nonce: _nonce
        });

        // Forward to the destination OApp's lzReceive if it's a contract.
        // EOAs can't receive lzReceive calls — just emit the event.
        uint256 codeSize;
        assembly { codeSize := extcodesize(_receiver) }

        if (codeSize > 0) {
            // Receiver is a contract — call lzReceive with try/catch
            try ILayerZeroReceiver(_receiver).lzReceive{value: 0}(
                origin,
                _guid,
                _message,
                msg.sender,  // executor = relay
                ""           // no extra data
            ) {
                emit PacketDelivered(_srcEid, _sender, _nonce, _receiver);
            } catch (bytes memory reason) {
                emit LzReceiveReverted(_receiver, reason);
                emit PacketDelivered(_srcEid, _sender, _nonce, _receiver);
            }
        } else {
            // Receiver is an EOA — message accepted but no OApp logic runs
            emit PacketDelivered(_srcEid, _sender, _nonce, _receiver);
        }
    }

    // ───── Endpoint Interface: setDelegate ─────

    function setDelegate(address _delegate) external {
        delegates[msg.sender] = _delegate;
    }

    // ───── Endpoint Interface: clear ─────

    /// @notice Confirms message receipt. In real LZ, OApp calls this after processing.
    function clear(
        address _oapp,
        Origin calldata _origin,
        bytes32 _guid,
        bytes calldata _message
    ) external {
        emit PacketDelivered(_origin.srcEid, _origin.sender, _origin.nonce, _oapp);
    }

    // ───── View helpers ─────

    function getOutboundNonce(address _sender, uint32 _dstEid, bytes32 _receiver)
        external view returns (uint64)
    {
        return outboundNonce[_sender][_dstEid][_receiver];
    }

    function getInboundNonce(address _receiver, uint32 _srcEid, bytes32 _sender)
        external view returns (uint64)
    {
        return inboundNonce[_receiver][_srcEid][_sender];
    }

    // Allow receiving ETH (for fee collection)
    receive() external payable {}
}
