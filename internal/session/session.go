package session

import (
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"sync"
	"time"

	"github.com/kunalmalvi/repoquiver/internal/datadir"
	"github.com/kunalmalvi/repoquiver/internal/logger"
)

type Message struct {
	Role    string    `json:"role"`
	Content string    `json:"content"`
	Time    time.Time `json:"time"`
}

type Session struct {
	ID        string                 `json:"id"`
	ProjectID string                 `json:"project_id"`
	Messages  []Message              `json:"messages"`
	CreatedAt time.Time              `json:"created_at"`
	UpdatedAt time.Time              `json:"updated_at"`
	Metadata  map[string]interface{} `json:"metadata"`
}

// SessionManager caches the sessions stored on disk. Other processes (a second
// server, or the sync hook) share the directory, so reads reload from disk and
// writes hold a cross-process lock.
type SessionManager struct {
	mu       sync.Mutex
	sessions map[string]*Session
	storage  string
}

// MaxMessageBytes caps one stored message so a runaway client cannot fill the
// disk or the next response.
const MaxMessageBytes = 256 << 10

func NewSessionManager(projectPath string) (*SessionManager, error) {
	storageDir, err := datadir.Ensure(projectPath, "sessions")
	if err != nil {
		return nil, fmt.Errorf("failed to create sessions dir: %w", err)
	}

	mgr := &SessionManager{
		sessions: make(map[string]*Session),
		storage:  storageDir,
	}
	mgr.loadSessions(logger.Warn)
	return mgr, nil
}

func (m *SessionManager) CreateSession(projectID string) (*Session, error) {
	projectID = strings.TrimSpace(projectID)
	if projectID == "" {
		projectID = "default"
	}

	m.mu.Lock()
	defer m.mu.Unlock()

	var id string
	for attempts := 0; attempts < 10; attempts++ {
		candidate, err := generateID()
		if err != nil {
			return nil, fmt.Errorf("failed to generate session id: %w", err)
		}
		if _, exists := m.sessions[candidate]; !exists {
			id = candidate
			break
		}
	}
	if id == "" {
		return nil, fmt.Errorf("failed to allocate a unique session id")
	}

	now := time.Now().UTC()
	session := &Session{
		ID:        id,
		ProjectID: projectID,
		Messages:  []Message{},
		CreatedAt: now,
		UpdatedAt: now,
		Metadata:  make(map[string]interface{}),
	}
	if err := m.saveSession(session); err != nil {
		return nil, fmt.Errorf("failed to persist new session: %w", err)
	}
	m.sessions[id] = session
	return cloneSession(session), nil
}

func (m *SessionManager) GetSession(id string) (*Session, bool) {
	m.mu.Lock()
	defer m.mu.Unlock()
	session, ok := m.refresh(id)
	if !ok {
		return nil, false
	}
	return cloneSession(session), true
}

func (m *SessionManager) AddMessage(sessionID, role, content string) error {
	if role != "user" && role != "assistant" {
		return fmt.Errorf("role must be 'user' or 'assistant'")
	}
	if len(content) > MaxMessageBytes {
		return fmt.Errorf("message is %d bytes; the limit is %d", len(content), MaxMessageBytes)
	}
	m.mu.Lock()
	defer m.mu.Unlock()

	unlock, err := m.lock()
	if err != nil {
		return err
	}
	defer unlock()

	// Append to what is on disk now, not to the cached copy: another process
	// may have added messages since it was loaded.
	session, err := m.readSession(sessionID)
	if errors.Is(err, os.ErrNotExist) {
		delete(m.sessions, sessionID)
		return fmt.Errorf("session not found: %s", sessionID)
	}
	if err != nil {
		return fmt.Errorf("failed to read session %s: %w", sessionID, err)
	}
	session.Messages = append(session.Messages, Message{
		Role:    role,
		Content: content,
		Time:    time.Now().UTC(),
	})
	session.UpdatedAt = time.Now().UTC()
	if err := m.saveSession(session); err != nil {
		return err
	}
	m.sessions[sessionID] = session
	return nil
}

func (m *SessionManager) GetMessages(sessionID string) []Message {
	m.mu.Lock()
	defer m.mu.Unlock()
	session, ok := m.refresh(sessionID)
	if !ok {
		return []Message{}
	}
	messages := make([]Message, len(session.Messages))
	copy(messages, session.Messages)
	return messages
}

func (m *SessionManager) ListSessions() []*Session {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.loadSessions(logger.Debug)
	result := make([]*Session, 0, len(m.sessions))
	for _, session := range m.sessions {
		result = append(result, cloneSession(session))
	}
	sortSessions(result)
	return result
}

func (m *SessionManager) ListSessionsByProject(projectID string) []*Session {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.loadSessions(logger.Debug)
	result := make([]*Session, 0)
	for _, session := range m.sessions {
		if session.ProjectID == projectID {
			result = append(result, cloneSession(session))
		}
	}
	sortSessions(result)
	return result
}

func (m *SessionManager) DeleteSession(id string) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	if !validSessionID(id) {
		return fmt.Errorf("session not found: %s", id)
	}
	unlock, err := m.lock()
	if err != nil {
		return err
	}
	defer unlock()
	if err := os.Remove(filepath.Join(m.storage, id+".json")); err != nil {
		if os.IsNotExist(err) {
			delete(m.sessions, id)
			return fmt.Errorf("session not found: %s", id)
		}
		return fmt.Errorf("failed to delete session file: %w", err)
	}
	delete(m.sessions, id)
	return nil
}

func (m *SessionManager) lock() (func(), error) {
	return datadir.Lock(filepath.Join(m.storage, ".lock"))
}

func (m *SessionManager) saveSession(session *Session) error {
	if !validSessionID(session.ID) {
		return fmt.Errorf("invalid session id")
	}
	data, err := json.MarshalIndent(session, "", "  ")
	if err != nil {
		return err
	}
	filePath := filepath.Join(m.storage, session.ID+".json")
	temp, err := os.CreateTemp(m.storage, ".session-*.tmp")
	if err != nil {
		return err
	}
	tempName := temp.Name()
	defer func() { _ = os.Remove(tempName) }()

	if err := temp.Chmod(0o600); err != nil {
		_ = temp.Close()
		return err
	}
	if _, err := temp.Write(data); err != nil {
		_ = temp.Close()
		return err
	}
	if err := temp.Sync(); err != nil {
		_ = temp.Close()
		return err
	}
	if err := temp.Close(); err != nil {
		return err
	}
	// Windows refuses to replace a file another process has open (for
	// example a second server loading sessions), so retry briefly.
	for attempt := 0; ; attempt++ {
		err = os.Rename(tempName, filePath)
		if err == nil || attempt >= 40 {
			return err
		}
		time.Sleep(25 * time.Millisecond)
	}
}

// readSession loads one session from disk. It does not need the file lock
// because saves replace files atomically.
func (m *SessionManager) readSession(id string) (*Session, error) {
	if !validSessionID(id) {
		return nil, os.ErrNotExist
	}
	data, err := os.ReadFile(filepath.Join(m.storage, id+".json"))
	if err != nil {
		return nil, err
	}
	var session Session
	if err := json.Unmarshal(data, &session); err != nil {
		return nil, fmt.Errorf("failed to decode: %w", err)
	}
	if session.ID != id {
		return nil, fmt.Errorf("file holds a different session id")
	}
	if session.Metadata == nil {
		session.Metadata = make(map[string]interface{})
	}
	if session.Messages == nil {
		session.Messages = []Message{}
	}
	return &session, nil
}

// refresh brings one cached session up to date. On a read error other than a
// missing file it keeps the cached copy. m.mu must be held.
func (m *SessionManager) refresh(id string) (*Session, bool) {
	session, err := m.readSession(id)
	switch {
	case err == nil:
		m.sessions[id] = session
	case errors.Is(err, os.ErrNotExist):
		delete(m.sessions, id)
	}
	session, ok := m.sessions[id]
	return session, ok
}

// loadSessions replaces the cache with what is on disk. m.mu must be held,
// except during construction.
func (m *SessionManager) loadSessions(report func(string, ...interface{})) {
	entries, err := os.ReadDir(m.storage)
	if err != nil {
		return
	}
	loaded := make(map[string]*Session, len(entries))
	for _, entry := range entries {
		if !entry.Type().IsRegular() || filepath.Ext(entry.Name()) != ".json" {
			continue
		}
		id := strings.TrimSuffix(entry.Name(), ".json")
		session, err := m.readSession(id)
		if err != nil {
			report("ignoring session file %s: %v", entry.Name(), err)
			if cached, ok := m.sessions[id]; ok && !errors.Is(err, os.ErrNotExist) {
				loaded[id] = cached
			}
			continue
		}
		loaded[id] = session
	}
	m.sessions = loaded
}

func generateID() (string, error) {
	random := make([]byte, 12)
	if _, err := rand.Read(random); err != nil {
		return "", err
	}
	return fmt.Sprintf("%d-%s", time.Now().Unix(), hex.EncodeToString(random)), nil
}

func validSessionID(id string) bool {
	if id == "" || len(id) > 128 || filepath.Base(id) != id {
		return false
	}
	for _, r := range id {
		if (r >= 'a' && r <= 'z') || (r >= 'A' && r <= 'Z') || (r >= '0' && r <= '9') || r == '-' || r == '_' {
			continue
		}
		return false
	}
	return true
}

func cloneSession(session *Session) *Session {
	if session == nil {
		return nil
	}
	clone := *session
	clone.Messages = append([]Message(nil), session.Messages...)
	clone.Metadata = make(map[string]interface{}, len(session.Metadata))
	for key, value := range session.Metadata {
		clone.Metadata[key] = value
	}
	return &clone
}

func sortSessions(sessions []*Session) {
	sort.Slice(sessions, func(i, j int) bool {
		if !sessions[i].UpdatedAt.Equal(sessions[j].UpdatedAt) {
			return sessions[i].UpdatedAt.After(sessions[j].UpdatedAt)
		}
		return sessions[i].ID < sessions[j].ID
	})
}
