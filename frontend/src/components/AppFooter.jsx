// SPDX-License-Identifier: AGPL-3.0-or-later

import React from 'react';
import { APP_VERSION } from '../version.js';

export default function AppFooter() {
  return (
    <footer className="app-footer">
      <p className="muted">Golinks &middot; {APP_VERSION}</p>
    </footer>
  );
}
