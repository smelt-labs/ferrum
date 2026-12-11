import React, { useEffect, useState } from 'react';
import { BrowserRouter, Navigate, Route, Routes } from 'react-router-dom';
import { apiFetch, clearAuthHeaders, getAuthHeaders } from './api';
import { AuthPage } from './pages/AuthPage';
import { ContactsPage } from './pages/ContactsPage';
import { DashboardPage } from './pages/DashboardPage';
import { SettingsPage } from './pages/SettingsPage';
import { WidgetPage } from './pages/WidgetPage';

export const App: React.FC = () => {
  const [loading, setLoading] = useState(true);
  const [needSetup, setNeedSetup] = useState(false);
  const [profile, setProfile] = useState<any>(null);

  const checkAuth = async () => {
    setLoading(true);
    try {
      const status = await apiFetch<{ needSetup: boolean }>('/api/auth/status');
      setNeedSetup(status.needSetup);
      if (status.needSetup) {
        clearAuthHeaders();
        setProfile(null);
      } else if (getAuthHeaders()) {
        try {
          const p = await apiFetch<any>('/api/v1/profile');
          setProfile(p);
        } catch {
          clearAuthHeaders();
          setProfile(null);
        }
      }
    } catch {
      setProfile(null);
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    checkAuth();
  }, []);

  if (loading) {
    return (
      <div className="min-h-screen flex items-center justify-center bg-slate-950 text-slate-400 text-sm">
        Loading Ferrum...
      </div>
    );
  }

  return (
    <BrowserRouter>
      <Routes>
        <Route path="/widget" element={<WidgetPage />} />
        <Route
          path="/contacts"
          element={profile ? <ContactsPage profile={profile} /> : <Navigate to="/" replace />}
        />
        <Route
          path="/settings"
          element={profile ? <SettingsPage profile={profile} /> : <Navigate to="/" replace />}
        />
        <Route
          path="/"
          element={
            profile ? (
              <DashboardPage profile={profile} onLogout={() => setProfile(null)} />
            ) : (
              <AuthPage
                needSetup={needSetup}
                onAuthenticated={() => {
                  setNeedSetup(false);
                  checkAuth();
                }}
              />
            )
          }
        />
        <Route path="*" element={<Navigate to="/" replace />} />
      </Routes>
    </BrowserRouter>
  );
};

export default App;
