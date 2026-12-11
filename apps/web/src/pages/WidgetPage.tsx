import React, { useEffect, useState } from 'react';
import { useSearchParams } from 'react-router-dom';
import { MessageSquare, Send } from 'lucide-react';
import { connectWs } from '../api';

export const WidgetPage: React.FC = () => {
  const [params] = useSearchParams();
  const websiteToken = params.get('website_token') || '';
  const [authToken, setAuthToken] = useState<string>('');
  const [pubsubToken, setPubsubToken] = useState<string>('');
  const [messages, setMessages] = useState<any[]>([]);
  const [text, setText] = useState('');
  const [error, setError] = useState('');

  useEffect(() => {
    if (!websiteToken) {
      setError('Missing website_token');
      return;
    }
    fetch('/api/v1/widget/config', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ website_token: websiteToken }),
    })
      .then((r) => r.json())
      .then((d) => {
        if (d.contact_auth_token) {
          setAuthToken(d.contact_auth_token);
          if (d.contact?.pubsub_token) setPubsubToken(d.contact.pubsub_token);
        } else {
          setError(d.error || 'Failed to initialize widget');
        }
      })
      .catch(() => setError('Failed to connect to widget API'));
  }, [websiteToken]);

  const loadMessages = async (tok: string) => {
    const res = await fetch('/api/v1/widget/messages', {
      headers: { 'X-Auth-Token': tok },
    });
    const d = await res.json().catch(() => ({}));
    if (d.payload) setMessages(d.payload);
  };

  useEffect(() => {
    if (!authToken) return;
    loadMessages(authToken);
  }, [authToken]);

  useEffect(() => {
    if (!pubsubToken || !authToken) return;
    const ws = connectWs(pubsubToken, (msg) => {
      if (msg.event === 'message.created') {
        loadMessages(authToken);
      }
    });
    return () => ws.close();
  }, [pubsubToken, authToken]);

  const handleSend = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!text.trim() || !authToken) return;
    const res = await fetch('/api/v1/widget/messages', {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        'X-Auth-Token': authToken,
      },
      body: JSON.stringify({ message: { content: text.trim() } }),
    });
    if (res.ok) {
      setText('');
      loadMessages(authToken);
    }
  };

  if (error) {
    return (
      <div className="min-h-screen bg-slate-950 flex items-center justify-center text-rose-400 text-sm">
        {error}
      </div>
    );
  }

  return (
    <div className="min-h-screen bg-slate-950 flex items-center justify-center p-4">
      <div className="w-full max-w-md h-[600px] rounded-2xl border border-slate-800 bg-slate-900 flex flex-col overflow-hidden shadow-2xl">
        <div className="h-14 bg-indigo-600 px-5 flex items-center gap-3 text-white shrink-0">
          <MessageSquare className="h-5 w-5" />
          <div>
            <div className="font-semibold text-sm">Ferrum Live Chat</div>
            <div className="text-[11px] text-indigo-100">We typically reply in a few minutes</div>
          </div>
        </div>

        <div className="flex-1 overflow-y-auto p-4 space-y-3">
          {messages.length === 0 ? (
            <div className="text-center text-xs text-slate-500 mt-10">
              Send a message below to start chatting!
            </div>
          ) : (
            messages.map((m) => {
              const isIncoming = m.message_type === 0 || m.message_type === 'incoming';
              return (
                <div
                  key={m.id}
                  className={`flex ${isIncoming ? 'justify-end' : 'justify-start'}`}
                >
                  <div
                    className={`max-w-[80%] rounded-2xl px-3.5 py-2 text-sm ${
                      isIncoming
                        ? 'bg-indigo-600 text-white'
                        : 'bg-slate-800 text-slate-100'
                    }`}
                  >
                    {m.content}
                  </div>
                </div>
              );
            })
          )}
        </div>

        <form onSubmit={handleSend} className="border-t border-slate-800 p-3 flex gap-2 bg-slate-950">
          <input
            type="text"
            value={text}
            onChange={(e) => setText(e.target.value)}
            placeholder="Type your message..."
            className="flex-1 rounded-xl border border-slate-700 bg-slate-900 px-3.5 py-2 text-sm text-white focus:border-indigo-500 focus:outline-none"
          />
          <button
            type="submit"
            className="rounded-xl bg-indigo-500 px-4 py-2 text-white hover:bg-indigo-400"
          >
            <Send className="h-4 w-4" />
          </button>
        </form>
      </div>
    </div>
  );
};
