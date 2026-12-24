import { useEffect, useRef, useState } from "react";
import { logout } from "../api";
import { Link, Outlet, useLocation, useNavigationType } from "react-router-dom";

export function AppShell() {
  const { pathname } = useLocation();
  const navigationType = useNavigationType();
  const previousPathname = useRef(pathname);
  const [signingOut, setSigningOut] = useState(false);
  const [signOutError, setSignOutError] = useState("");

  useEffect(() => {
    const changedPage = previousPathname.current !== pathname;
    previousPathname.current = pathname;
    if (changedPage && navigationType !== "POP") {
      window.scrollTo(0, 0);
    }
  }, [pathname, navigationType]);

  async function signOut() {
    setSigningOut(true);
    setSignOutError("");
    try {
      await logout();
    } catch {
      setSignOutError("Could not sign out. Try again.");
      setSigningOut(false);
    }
  }

  return (
    <div className="min-h-screen bg-canvas text-ink">
      <header className="border-b border-black/5 bg-white">
        <div className="mx-auto flex max-w-7xl items-center justify-between px-5 py-4 sm:px-8">
          <Link to="/" className="flex items-center gap-3" aria-label="TimeTracker home">
            <img src="/logo.png" className="size-11 object-contain" alt="" />
            <span>
              <span className="block text-xl font-semibold tracking-tight text-heading">TimeTracker</span>
            </span>
          </Link>
          <nav className="flex flex-wrap items-center gap-4 text-sm" aria-label="Main navigation">
            <Link to="/">Team</Link><Link to="/devices">Link Device</Link><Link to="/admins">Admins</Link>
            <button onClick={signOut} disabled={signingOut} className="auth-secondary">Sign out</button>
          </nav>
        </div>
      </header>
      <main className="mx-auto max-w-7xl px-5 py-10 sm:px-8 sm:py-14">
        {signOutError && <p className="mb-4 text-sm text-[#b42318]" role="alert">{signOutError}</p>}
        <Outlet />
      </main>
    </div>
  );
}
