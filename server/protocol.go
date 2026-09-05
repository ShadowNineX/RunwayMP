package main

import (
	"encoding/binary"
	"errors"
	"math"
	"strings"
	"unicode/utf8"
)

const (
	protocolMagic   uint32 = 0x504D5752
	protocolVersion byte   = 7

	packetWelcome          byte = 1
	packetPlayerJoined     byte = 2
	packetPlayerLeft       byte = 3
	packetClientTransform  byte = 4
	packetServerTransform  byte = 5
	packetMapSelect        byte = 6
	packetSessionState     byte = 7
	packetSetRules         byte = 8
	packetSetName          byte = 9
	packetPlayerName       byte = 10
	packetSetAppearance    byte = 11
	packetPlayerAppearance byte = 12
	packetCarBump          byte = 13
	packetLevelClock       byte = 14

	headerSize                      = 8
	welcomePacketSize               = 16
	playerEventSize                 = 16
	clientTransformSize             = 132
	serverTransformSize             = 136
	mapSelectPacketSize             = 76
	sessionPacketSize               = 88
	setRulesPacketSize              = 12
	setNamePacketSize               = 44
	playerNamePacketSize            = 48
	setAppearancePacketSize         = 1036
	playerAppearancePacketSize      = 1040
	carBumpPacketSize               = 36
	levelClockPacketSize            = 24
	maxMapIDBytes                   = 64
	maxPlayerNameBytes              = 32
	ruleDeleterEnabled         byte = 1 << 0
	ruleTimerEnabled           byte = 1 << 1
	ruleCarBumpsEnabled        byte = 1 << 2
	defaultRules               byte = ruleDeleterEnabled | ruleTimerEnabled
	validRulesMask             byte = defaultRules | ruleCarBumpsEnabled
	maxLocalPositionCM              = 100000000.0
	maxAbsolutePositionCM           = 2200000000.0
	maxAngleDegrees                 = 360000.0
)

type clientTransform struct {
	Sequence  uint32
	MapEpoch  uint32
	Origin    [3]int32
	Pos       [3]float32
	Rot       [3]float32
	Progress  float32
	Animation vehicleAnimation
}

type vehicleAnimation struct {
	WheelZ      [5]float32
	WheelSpin   [4]float32
	WheelHover  [4]float32
	WheelSteer  float32
	DriftLift   float32
	DriftBounce float32
	BodyRoll    float32
	BodyPitch   float32
	Flags       uint32
}

type sessionState struct {
	HostID      uint32 `json:"host_id"`
	PlayerCount uint32 `json:"player_count"`
	MapEpoch    uint32 `json:"map_epoch"`
	Rules       byte   `json:"rules"`
	MapID       string `json:"active_map_id"`
}

type carBump struct {
	MapEpoch      uint32
	EventSequence uint32
	IssuedMS      uint64
	DeltaVelocity [3]float32
}

type levelClock struct {
	MapEpoch      uint32
	EventSequence uint32
	ElapsedMS     uint64
}

func putHeader(data []byte, packetType byte) {
	binary.LittleEndian.PutUint32(data[0:4], protocolMagic)
	data[4] = protocolVersion
	data[5] = packetType
	binary.LittleEndian.PutUint16(data[6:8], uint16(len(data)))
}

func validHeader(data []byte, packetType byte, size int) bool {
	return len(data) == size &&
		binary.LittleEndian.Uint32(data[0:4]) == protocolMagic &&
		data[4] == protocolVersion && data[5] == packetType &&
		int(binary.LittleEndian.Uint16(data[6:8])) == size
}

func encodeWelcome(playerID, playerCount uint32) []byte {
	data := make([]byte, welcomePacketSize)
	putHeader(data, packetWelcome)
	binary.LittleEndian.PutUint32(data[8:12], playerID)
	binary.LittleEndian.PutUint32(data[12:16], playerCount)
	return data
}

func encodePlayerEvent(packetType byte, playerID, playerCount uint32) []byte {
	data := make([]byte, playerEventSize)
	putHeader(data, packetType)
	binary.LittleEndian.PutUint32(data[8:12], playerID)
	binary.LittleEndian.PutUint32(data[12:16], playerCount)
	return data
}

func encodeSessionState(session sessionState) []byte {
	data := make([]byte, sessionPacketSize)
	putHeader(data, packetSessionState)
	binary.LittleEndian.PutUint32(data[8:12], session.HostID)
	binary.LittleEndian.PutUint32(data[12:16], session.PlayerCount)
	binary.LittleEndian.PutUint32(data[16:20], session.MapEpoch)
	data[20] = byte(len(session.MapID))
	data[21] = session.Rules
	copy(data[24:24+len(session.MapID)], session.MapID)
	return data
}

func encodeCarBump(bump carBump) []byte {
	data := make([]byte, carBumpPacketSize)
	putHeader(data, packetCarBump)
	binary.LittleEndian.PutUint32(data[8:12], bump.MapEpoch)
	binary.LittleEndian.PutUint32(data[12:16], bump.EventSequence)
	binary.LittleEndian.PutUint64(data[16:24], bump.IssuedMS)
	for i := range 3 {
		binary.LittleEndian.PutUint32(data[24+i*4:28+i*4], math.Float32bits(bump.DeltaVelocity[i]))
	}
	return data
}

func encodeLevelClock(clock levelClock) []byte {
	data := make([]byte, levelClockPacketSize)
	putHeader(data, packetLevelClock)
	binary.LittleEndian.PutUint32(data[8:12], clock.MapEpoch)
	binary.LittleEndian.PutUint32(data[12:16], clock.EventSequence)
	binary.LittleEndian.PutUint64(data[16:24], clock.ElapsedMS)
	return data
}

func decodeSetRules(data []byte) (byte, error) {
	if !validHeader(data, packetSetRules, setRulesPacketSize) {
		return 0, errors.New("invalid rules packet header")
	}
	rules := data[8]
	if rules&^validRulesMask != 0 || data[9] != 0 || data[10] != 0 || data[11] != 0 {
		return 0, errors.New("invalid rules packet")
	}
	return rules, nil
}

func encodePlayerName(playerID uint32, name string) []byte {
	data := make([]byte, playerNamePacketSize)
	putHeader(data, packetPlayerName)
	binary.LittleEndian.PutUint32(data[8:12], playerID)
	data[12] = byte(len(name))
	copy(data[16:16+len(name)], name)
	return data
}

func decodeSetName(data []byte) (string, error) {
	if !validHeader(data, packetSetName, setNamePacketSize) {
		return "", errors.New("invalid name packet header")
	}
	nameLength := int(data[8])
	if nameLength == 0 || nameLength > maxPlayerNameBytes || data[9] != 0 || data[10] != 0 || data[11] != 0 {
		return "", errors.New("invalid name packet metadata")
	}
	for _, value := range data[12+nameLength : 12+maxPlayerNameBytes] {
		if value != 0 {
			return "", errors.New("name packet has nonzero padding")
		}
	}
	name := string(data[12 : 12+nameLength])
	if !validDisplayName(name) {
		return "", errors.New("invalid player name")
	}
	return name, nil
}

func validDisplayName(name string) bool {
	if len(name) == 0 || len(name) > maxPlayerNameBytes || !utf8.ValidString(name) || strings.TrimSpace(name) == "" {
		return false
	}
	for _, value := range name {
		if value < 32 || value == 127 {
			return false
		}
	}
	return true
}

func decodeMapSelect(data []byte) (string, error) {
	if !validHeader(data, packetMapSelect, mapSelectPacketSize) {
		return "", errors.New("invalid map selection packet header")
	}
	mapIDLength := int(data[8])
	if mapIDLength > maxMapIDBytes || data[9] != 0 || data[10] != 0 || data[11] != 0 {
		return "", errors.New("invalid map selection metadata")
	}
	for _, value := range data[12+mapIDLength : 12+maxMapIDBytes] {
		if value != 0 {
			return "", errors.New("map selection has nonzero padding")
		}
	}
	mapID := string(data[12 : 12+mapIDLength])
	if !validMapID(mapID) {
		return "", errors.New("invalid map identifier")
	}
	return mapID, nil
}

func validMapID(mapID string) bool {
	if len(mapID) > maxMapIDBytes {
		return false
	}
	for i := 0; i < len(mapID); i++ {
		value := mapID[i]
		if !(value >= 'a' && value <= 'z' ||
			value >= 'A' && value <= 'Z' ||
			value >= '0' && value <= '9' ||
			value == '_' || value == '.' || value == '/' || value == '-') {
			return false
		}
	}
	return true
}

func decodeClientTransform(data []byte) (clientTransform, error) {
	if !validHeader(data, packetClientTransform, clientTransformSize) {
		return clientTransform{}, errors.New("invalid transform packet header")
	}

	packet := clientTransform{
		Sequence: binary.LittleEndian.Uint32(data[8:12]),
		MapEpoch: binary.LittleEndian.Uint32(data[12:16]),
		Origin: [3]int32{
			int32(binary.LittleEndian.Uint32(data[16:20])),
			int32(binary.LittleEndian.Uint32(data[20:24])),
			int32(binary.LittleEndian.Uint32(data[24:28])),
		},
	}
	for i := range 3 {
		packet.Pos[i] = math.Float32frombits(binary.LittleEndian.Uint32(data[28+i*4 : 32+i*4]))
		packet.Rot[i] = math.Float32frombits(binary.LittleEndian.Uint32(data[40+i*4 : 44+i*4]))
	}
	if !validTransform(packet) {
		return clientTransform{}, errors.New("invalid transform")
	}
	packet.Progress = math.Float32frombits(binary.LittleEndian.Uint32(data[52:56]))
	if !validProgress(packet.Progress) {
		return clientTransform{}, errors.New("invalid progress")
	}
	packet.Animation = decodeVehicleAnimation(data[56:132])
	if !validVehicleAnimation(packet.Animation) {
		return clientTransform{}, errors.New("invalid vehicle animation")
	}
	return packet, nil
}

func decodeVehicleAnimation(data []byte) vehicleAnimation {
	var animation vehicleAnimation
	for i := range 5 {
		animation.WheelZ[i] = math.Float32frombits(binary.LittleEndian.Uint32(data[i*4 : i*4+4]))
	}
	for i := range 4 {
		animation.WheelSpin[i] = math.Float32frombits(binary.LittleEndian.Uint32(data[20+i*4 : 24+i*4]))
		animation.WheelHover[i] = math.Float32frombits(binary.LittleEndian.Uint32(data[36+i*4 : 40+i*4]))
	}
	animation.WheelSteer = math.Float32frombits(binary.LittleEndian.Uint32(data[52:56]))
	animation.DriftLift = math.Float32frombits(binary.LittleEndian.Uint32(data[56:60]))
	animation.DriftBounce = math.Float32frombits(binary.LittleEndian.Uint32(data[60:64]))
	animation.BodyRoll = math.Float32frombits(binary.LittleEndian.Uint32(data[64:68]))
	animation.BodyPitch = math.Float32frombits(binary.LittleEndian.Uint32(data[68:72]))
	animation.Flags = binary.LittleEndian.Uint32(data[72:76])
	return animation
}
func encodeVehicleAnimation(data []byte, animation vehicleAnimation) {
	for i := range 5 {
		binary.LittleEndian.PutUint32(data[i*4:i*4+4], math.Float32bits(animation.WheelZ[i]))
	}
	for i := range 4 {
		binary.LittleEndian.PutUint32(data[20+i*4:24+i*4], math.Float32bits(animation.WheelSpin[i]))
		binary.LittleEndian.PutUint32(data[36+i*4:40+i*4], math.Float32bits(animation.WheelHover[i]))
	}
	binary.LittleEndian.PutUint32(data[52:56], math.Float32bits(animation.WheelSteer))
	binary.LittleEndian.PutUint32(data[56:60], math.Float32bits(animation.DriftLift))
	binary.LittleEndian.PutUint32(data[60:64], math.Float32bits(animation.DriftBounce))
	binary.LittleEndian.PutUint32(data[64:68], math.Float32bits(animation.BodyRoll))
	binary.LittleEndian.PutUint32(data[68:72], math.Float32bits(animation.BodyPitch))
	binary.LittleEndian.PutUint32(data[72:76], animation.Flags)
}
func validVehicleAnimation(animation vehicleAnimation) bool {
	for i := range 5 {
		if !finiteBound(animation.WheelZ[i], 1000) {
			return false
		}
	}
	for i := range 4 {
		if !finiteBound(animation.WheelSpin[i], 360) || !finiteBound(animation.WheelHover[i], 1) || animation.WheelHover[i] < 0 {
			return false
		}
	}
	return finiteBound(animation.WheelSteer, 360) && finiteBound(animation.DriftLift, 1000) && finiteBound(animation.DriftBounce, 1000) && finiteBound(animation.BodyRoll, 360) && finiteBound(animation.BodyPitch, 360) && animation.Flags&^31 == 0
}
func finiteBound(value float32, bound float64) bool {
	return !math.IsNaN(float64(value)) && !math.IsInf(float64(value), 0) && math.Abs(float64(value)) <= bound
}

func validTransform(packet clientTransform) bool {
	for i := range 3 {
		position := float64(packet.Pos[i])
		angle := float64(packet.Rot[i])
		if math.IsNaN(position) || math.IsInf(position, 0) ||
			math.IsNaN(angle) || math.IsInf(angle, 0) ||
			math.Abs(position) > maxLocalPositionCM || math.Abs(angle) > maxAngleDegrees ||
			math.Abs(float64(packet.Origin[i])+position) > maxAbsolutePositionCM {
			return false
		}
	}
	return true
}

func validProgress(progress float32) bool {
	return progress == -1 || (!math.IsNaN(float64(progress)) && !math.IsInf(float64(progress), 0) && progress >= 0 && progress <= 1)
}

func validAppearance(value string) bool {
	if len(value) == 0 || len(value) > 1024 || !utf8.ValidString(value) {
		return false
	}
	for _, character := range value {
		if character < 0x20 || character == 0x7f {
			return false
		}
	}
	return true
}
func decodeSetAppearance(data []byte) (string, error) {
	if !validHeader(data, packetSetAppearance, setAppearancePacketSize) {
		return "", errors.New("invalid appearance packet header")
	}
	length := int(binary.LittleEndian.Uint16(data[8:10]))
	if length < 1 || length > 1024 || binary.LittleEndian.Uint16(data[10:12]) != 0 {
		return "", errors.New("invalid appearance metadata")
	}
	for _, value := range data[12+length:] {
		if value != 0 {
			return "", errors.New("appearance has nonzero padding")
		}
	}
	value := string(data[12 : 12+length])
	if !validAppearance(value) {
		return "", errors.New("invalid appearance")
	}
	return value, nil
}
func encodePlayerAppearance(playerID uint32, appearance string) []byte {
	data := make([]byte, playerAppearancePacketSize)
	putHeader(data, packetPlayerAppearance)
	binary.LittleEndian.PutUint32(data[8:12], playerID)
	binary.LittleEndian.PutUint16(data[12:14], uint16(len(appearance)))
	copy(data[16:], appearance)
	return data
}

func encodeServerTransform(playerID uint32, packet clientTransform) []byte {
	data := make([]byte, serverTransformSize)
	putHeader(data, packetServerTransform)
	binary.LittleEndian.PutUint32(data[8:12], playerID)
	binary.LittleEndian.PutUint32(data[12:16], packet.Sequence)
	binary.LittleEndian.PutUint32(data[16:20], packet.MapEpoch)
	for i := range 3 {
		binary.LittleEndian.PutUint32(data[20+i*4:24+i*4], uint32(packet.Origin[i]))
		binary.LittleEndian.PutUint32(data[32+i*4:36+i*4], math.Float32bits(packet.Pos[i]))
		binary.LittleEndian.PutUint32(data[44+i*4:48+i*4], math.Float32bits(packet.Rot[i]))
	}
	binary.LittleEndian.PutUint32(data[56:60], math.Float32bits(packet.Progress))
	encodeVehicleAnimation(data[60:136], packet.Animation)
	return data
}

func sequenceIsNewer(sequence, previous uint32) bool {
	return int32(sequence-previous) > 0
}
