// Lucide. The icon paths below are build-time constants. See licenses.txt.
window.gentIcons = (() => {
  const paths = {
    // Additional chat icons from lucide-static 1.96.0.
    "alarm-clock":
      '<circle cx="12" cy="13" r="8" />  <path d="M12 9v4l2 2" />  <path d="M5 3 2 6" />  <path d="m22 6-3-3" />  <path d="M6.38 18.7 4 21" />  <path d="M17.64 18.67 20 21" />',
    "antenna":
      '<path d="M2 12 7 2" />  <path d="m7 12 5-10" />  <path d="m12 12 5-10" />  <path d="m17 12 5-10" />  <path d="M4.5 7h15" />  <path d="M12 16v6" />',
    "archive":
      '<rect width="20" height="5" x="2" y="3" rx="1" />  <path d="M4 8v11a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8" />  <path d="M10 12h4" />',
    "atom":
      '<circle cx="12" cy="12" r="1" />  <path d="M20.2 20.2c2.04-2.03.02-7.36-4.5-11.9-4.54-4.52-9.87-6.54-11.9-4.5-2.04 2.03-.02 7.36 4.5 11.9 4.54 4.52 9.87 6.54 11.9 4.5" />  <path d="M15.7 15.7c4.52-4.54 6.54-9.87 4.5-11.9-2.03-2.04-7.36-.02-11.9 4.5-4.52 4.54-6.54 9.87-4.5 11.9 2.03 2.04 7.36.02 11.9-4.5" />',
    "audio-waveform":
      '<path d="M2 13a2 2 0 0 0 2-2V7a2 2 0 0 1 4 0v13a2 2 0 0 0 4 0V4a2 2 0 0 1 4 0v13a2 2 0 0 0 4 0v-4a2 2 0 0 1 2-2" />',
    "binary":
      '<rect x="14" y="14" width="4" height="6" rx="2" />  <rect x="6" y="4" width="4" height="6" rx="2" />  <path d="M6 20h4" />  <path d="M14 10h4" />  <path d="M6 14h2v6" />  <path d="M14 4h2v6" />',
    "blocks":
      '<path d="M10 22V7a1 1 0 0 0-1-1H4a2 2 0 0 0-2 2v12a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-5a1 1 0 0 0-1-1H2" />  <rect x="14" y="2" width="8" height="8" rx="1" />',
    "book-open":
      '<path d="M12 5v16" />  <path d="M20.001 19A2 2 0 0 0 22 17V5a2 2 0 0 0-1.999-2L16 3.002A5 5 0 0 0 12 5a5 5 0 0 0-4-2H4a2 2 0 0 0-2 2v12a2 2 0 0 0 1.999 2H8a5 5 0 0 1 4 2 5 5 0 0 1 4-2z" />',
    "bot":
      '<path d="M12 8V4H8" />  <rect width="16" height="12" x="4" y="8" rx="2" />  <path d="M2 14h2" />  <path d="M20 14h2" />  <path d="M15 13v2" />  <path d="M9 13v2" />',
    "box":
      '<path d="M21 8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16Z" />  <path d="m3.3 7 8.7 5 8.7-5" />  <path d="M12 22V12" />',
    "brain-circuit":
      '<path d="M12 13h4" />  <path d="M12 18h6a2 2 0 0 1 2 2v1" />  <path d="M12 8h8" />  <path d="M12 9a4.17 4.17 0 0 1-3 4" />  <path d="M16 8V5a2 2 0 0 1 2-2" />  <path d="M6 18a4 4 0 0 1-2-7.465" />  <path d="M6.004 5.125a4 4 0 0 0-2.526 5.77" />  <path d="M6.294 6.294A3 3 0 1 1 12 5v13a4 4 0 1 1-7.967-.518" />  <circle cx="16" cy="13" r=".5" fill="currentColor" />  <circle cx="18" cy="3" r=".5" fill="currentColor" />  <circle cx="20" cy="21" r=".5" fill="currentColor" />  <circle cx="20" cy="8" r=".5" fill="currentColor" />',
    "briefcase-business":
      '<path d="M12 12h.01" />  <path d="M16 6V4a2 2 0 0 0-2-2h-4a2 2 0 0 0-2 2v2" />  <path d="M22 13a18.15 18.15 0 0 1-20 0" />  <rect width="20" height="14" x="2" y="6" rx="2" />',
    "bug":
      '<path d="M12 20v-9" />  <path d="M14 7a4 4 0 0 1 4 4v3a6 6 0 0 1-12 0v-3a4 4 0 0 1 4-4z" />  <path d="M14.12 3.88 16 2" />  <path d="M21 21a4 4 0 0 0-3.81-4" />  <path d="M21 5a4 4 0 0 1-3.55 3.97" />  <path d="M22 13h-4" />  <path d="M3 21a4 4 0 0 1 3.81-4" />  <path d="M3 5a4 4 0 0 0 3.55 3.97" />  <path d="M6 13H2" />  <path d="m8 2 1.88 1.88" />  <path d="M9 7.13V6a3 3 0 1 1 6 0v1.13" />',
    "calendar":
      '<path d="M8 2v3" />  <path d="M16 2v3" />  <rect x="3" y="3" width="18" height="18" rx="2" />  <path d="M3 9h18" />',
    "camera":
      '<path d="M13.997 4a2 2 0 0 1 1.76 1.05l.486.9A2 2 0 0 0 18.003 7H20a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V9a2 2 0 0 1 2-2h1.997a2 2 0 0 0 1.759-1.048l.489-.904A2 2 0 0 1 10.004 4z" />  <circle cx="12" cy="13" r="3" />',
    "chart-candlestick":
      '<path d="M9 5v4" />  <rect width="4" height="6" x="7" y="9" rx="1" />  <path d="M9 15v2" />  <path d="M17 3v2" />  <rect width="4" height="8" x="15" y="5" rx="1" />  <path d="M17 13v3" />  <path d="M3 3v16a2 2 0 0 0 2 2h16" />',
    "chart-line":
      '<path d="M3 3v16a2 2 0 0 0 2 2h16" />  <path d="m19 9-5 5-4-4-3 3" />',
    "circuit-board":
      '<rect width="18" height="18" x="3" y="3" rx="2" />  <path d="M11 9h4a2 2 0 0 0 2-2V3" />  <circle cx="9" cy="9" r="2" />  <path d="M7 21v-4a2 2 0 0 1 2-2h4" />  <circle cx="15" cy="15" r="2" />',
    "clipboard-list":
      '<rect width="8" height="4" x="8" y="2" rx="1" ry="1" />  <path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2" />  <path d="M12 11h4" />  <path d="M12 16h4" />  <path d="M8 11h.01" />  <path d="M8 16h.01" />',
    "code":
      '<path d="m16 18 6-6-6-6" />  <path d="m8 6-6 6 6 6" />',
    "compass":
      '<circle cx="12" cy="12" r="10" />  <path d="m16.24 7.76-1.804 5.411a2 2 0 0 1-1.265 1.265L7.76 16.24l1.804-5.411a2 2 0 0 1 1.265-1.265z" />',
    "cpu":
      '<path d="M12 20v2" />  <path d="M12 2v2" />  <path d="M17 20v2" />  <path d="M17 2v2" />  <path d="M2 12h2" />  <path d="M2 17h2" />  <path d="M2 7h2" />  <path d="M20 12h2" />  <path d="M20 17h2" />  <path d="M20 7h2" />  <path d="M7 20v2" />  <path d="M7 2v2" />  <rect x="4" y="4" width="16" height="16" rx="2" />  <rect x="8" y="8" width="8" height="8" rx="1" />',
    "diamond":
      '<path d="M2.7 10.3a2.41 2.41 0 0 0 0 3.41l7.59 7.59a2.41 2.41 0 0 0 3.41 0l7.59-7.59a2.41 2.41 0 0 0 0-3.41L13.7 2.71a2.41 2.41 0 0 0-3.41 0Z" />',
    "copy": '<rect width="14" height="14" x="8" y="8" rx="2"/><path d="M4 16a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2"/>',
    "eye":
      '<path d="M2.062 12.348a1 1 0 0 1 0-.696 10.75 10.75 0 0 1 19.876 0 1 1 0 0 1 0 .696 10.75 10.75 0 0 1-19.876 0" />  <circle cx="12" cy="12" r="3" />',
    "feather":
      '<path d="M14.086 18.412A2 2 0 0 1 12.67 19H5v-7.672a2 2 0 0 1 .586-1.414L11.75 3.75a6 6 0 1 1 8.49 8.49z" />  <path d="M16 8 2 22" />  <path d="M17.488 15H9" />',
    "file-code":
      '<path d="M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z" />  <path d="M14 2v5a1 1 0 0 0 1 1h5" />  <path d="M10 12.5 8 15l2 2.5" />  <path d="m14 12.5 2 2.5-2 2.5" />',
    "fish":
      '<path d="M6.5 12c.94-3.46 4.94-6 8.5-6s6.06 2.54 7 6c-.94 3.47-3.44 6-7 6s-7.56-2.53-8.5-6" />  <path d="M18 12v.5" />  <path d="M16 17.93a9.77 9.77 0 0 1 0-11.86" />  <path d="M7 10.67C7 8 5.58 5.97 2.73 5.5c-1 1.5-1 5 .23 6.5-1.24 1.5-1.24 5-.23 6.5C5.58 18.03 7 16 7 13.33" />  <path d="M10.46 7.26C10.2 5.88 9.17 4.24 8 3h5.8a2 2 0 0 1 1.98 1.67l.23 1.4" />  <path d="m16.01 17.93-.23 1.4A2 2 0 0 1 13.8 21H9.5a5.96 5.96 0 0 0 1.49-3.98" />',
    "flag":
      '<path d="M4 22V4a1 1 0 0 1 .4-.8A6 6 0 0 1 8 2c3 0 5 2 7.333 2q2 0 3.067-.8A1 1 0 0 1 20 4v10a1 1 0 0 1-.4.8A6 6 0 0 1 16 16c-3 0-5-2-8-2a6 6 0 0 0-4 1.528" />',
    "flame":
      '<path d="M12 3q1 4 4 6.5t3 5.5a1 1 0 0 1-14 0 5 5 0 0 1 1-3 1 1 0 0 0 5 0c0-2-1.5-3-1.5-5q0-2 2.5-4" />',
    "folder-code":
      '<path d="M10 10.5 8 13l2 2.5" />  <path d="m14 10.5 2 2.5-2 2.5" />  <path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2z" />',
    "gauge":
      '<path d="m12 14 4-4" />  <path d="M3.34 19a10 10 0 1 1 17.32 0" />',
    "git-branch":
      '<path d="M15 6a9 9 0 0 0-9 9V3" />  <circle cx="18" cy="6" r="3" />  <circle cx="6" cy="18" r="3" />',
    "git-merge":
      '<circle cx="18" cy="18" r="3" />  <circle cx="6" cy="6" r="3" />  <path d="M6 21V9a9 9 0 0 0 9 9" />',
    "globe":
      '<circle cx="12" cy="12" r="10" />  <path d="M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20" />  <path d="M2 12h20" />',
    "graduation-cap":
      '<path d="M21.42 10.922a1 1 0 0 0-.019-1.838L12.83 5.18a2 2 0 0 0-1.66 0L2.6 9.08a1 1 0 0 0 0 1.832l8.57 3.908a2 2 0 0 0 1.66 0z" />  <path d="M22 10v6" />  <path d="M6 12.5V16a6 3 0 0 0 12 0v-3.5" />',
    "hard-drive":
      '<path d="M10 16h.01" />  <path d="M2.212 11.577a2 2 0 0 0-.212.896V18a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-5.527a2 2 0 0 0-.212-.896L18.55 5.11A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z" />  <path d="M21.946 12.013H2.054" />  <path d="M6 16h.01" />',
    "headphones":
      '<path d="M3 14h3a2 2 0 0 1 2 2v3a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-7a9 9 0 0 1 18 0v7a2 2 0 0 1-2 2h-1a2 2 0 0 1-2-2v-3a2 2 0 0 1 2-2h3" />',
    "heart-pulse":
      '<path d="M2 9.5a5.5 5.5 0 0 1 9.591-3.676.56.56 0 0 0 .818 0A5.49 5.49 0 0 1 22 9.5c0 2.29-1.5 4-3 5.5l-5.492 5.313a2 2 0 0 1-3 .019L5 15c-1.5-1.5-3-3.2-3-5.5" />  <path d="M3.22 13H9.5l.5-1 2 4.5 2-7 1.5 3.5h5.27" />',
    "hexagon":
      '<path d="M21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16" />',
    "key-round":
      '<path d="M2.586 17.414A2 2 0 0 0 2 18.828V21a1 1 0 0 0 1 1h3a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h1a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h.172a2 2 0 0 0 1.414-.586l.814-.814a6.5 6.5 0 1 0-4-4z" />  <circle cx="16.5" cy="7.5" r=".5" fill="currentColor" />',
    "laptop":
      '<path d="M18 5a2 2 0 0 1 2 2v8.526a2 2 0 0 0 .212.897l1.068 2.127a1 1 0 0 1-.9 1.45H3.62a1 1 0 0 1-.9-1.45l1.068-2.127A2 2 0 0 0 4 15.526V7a2 2 0 0 1 2-2z" />  <path d="M20.054 15.987H3.946" />',
    "layers":
      '<path d="M12.83 2.18a2 2 0 0 0-1.66 0L2.6 6.08a1 1 0 0 0 0 1.83l8.58 3.91a2 2 0 0 0 1.66 0l8.58-3.9a1 1 0 0 0 0-1.83z" />  <path d="M2 12a1 1 0 0 0 .58.91l8.6 3.91a2 2 0 0 0 1.65 0l8.58-3.9A1 1 0 0 0 22 12" />  <path d="M2 17a1 1 0 0 0 .58.91l8.6 3.91a2 2 0 0 0 1.65 0l8.58-3.9A1 1 0 0 0 22 17" />',
    "lightbulb":
      '<path d="M15 14c.2-1 .7-1.7 1.5-2.5 1-.9 1.5-2.2 1.5-3.5A6 6 0 0 0 6 8c0 1 .2 2.2 1.5 3.5.7.7 1.3 1.5 1.5 2.5" />  <path d="M9 18h6" />  <path d="M10 22h4" />',
    "lock":
      '<rect width="18" height="11" x="3" y="11" rx="2" ry="2" />  <path d="M7 11V7a5 5 0 0 1 10 0v4" />',
    "mail":
      '<path d="m22 7-8.991 5.727a2 2 0 0 1-2.009 0L2 7" />  <rect x="2" y="4" width="20" height="16" rx="2" />',
    "map":
      '<path d="M14.106 5.553a2 2 0 0 0 1.788 0l3.659-1.83A1 1 0 0 1 21 4.619v12.764a1 1 0 0 1-.553.894l-4.553 2.277a2 2 0 0 1-1.788 0l-4.212-2.106a2 2 0 0 0-1.788 0l-3.659 1.83A1 1 0 0 1 3 19.381V6.618a1 1 0 0 1 .553-.894l4.553-2.277a2 2 0 0 1 1.788 0z" />  <path d="M15 5.764v15" />  <path d="M9 3.236v15" />',
    "microscope":
      '<path d="M6 18h8" />  <path d="M3 22h18" />  <path d="M14 22a7 7 0 1 0 0-14h-1" />  <path d="M9 14h2" />  <path d="M9 12a2 2 0 0 1-2-2V6h6v4a2 2 0 0 1-2 2Z" />  <path d="M12 6V3a1 1 0 0 0-1-1H9a1 1 0 0 0-1 1v3" />',
    "mountain":
      '<path d="M9.895 2.553a1 1 0 0 0-1.777-.021l-.061.135-6 17A1 1 0 0 0 3 21h18a1 1 0 0 0 .942-1.336l-5-14a1 1 0 0 0-1.717-.296l-1.208 1.993a1 1 0 0 1-1.752-.067z" />',
    "music":
      '<path d="M21 16V3a1 1 0 0 0-1.28-.96l-10 2.917a1 1 0 0 0-.72.96V19" />  <circle cx="18" cy="16" r="3" />  <circle cx="6" cy="19" r="3" />',
    "network":
      '<rect x="16" y="16" width="6" height="6" rx="1" />  <rect x="2" y="16" width="6" height="6" rx="1" />  <rect x="9" y="2" width="6" height="6" rx="1" />  <path d="M5 16v-3a1 1 0 0 1 1-1h12a1 1 0 0 1 1 1v3" />  <path d="M12 12V8" />',
    "orbit":
      '<path d="M20.341 6.484A10 10 0 0 1 10.266 21.85" />  <path d="M3.659 17.516A10 10 0 0 1 13.74 2.152" />  <circle cx="12" cy="12" r="3" />  <circle cx="19" cy="5" r="2" />  <circle cx="5" cy="19" r="2" />',
    "palette":
      '<path d="M12 22a1 1 0 0 1 0-20 10 9 0 0 1 10 9 5 5 0 0 1-5 5h-2.25a1.75 1.75 0 0 0-1.4 2.8l.3.4a1.75 1.75 0 0 1-1.4 2.8z" />  <circle cx="13.5" cy="6.5" r=".5" fill="currentColor" />  <circle cx="17.5" cy="10.5" r=".5" fill="currentColor" />  <circle cx="6.5" cy="12.5" r=".5" fill="currentColor" />  <circle cx="8.5" cy="7.5" r=".5" fill="currentColor" />',
    "pencil":
      '<path d="M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z" />  <path d="m15 5 4 4" />',
    "plane":
      '<path d="M17.8 19.2 16 11l3.5-3.5C21 6 21.5 4 21 3c-1-.5-3 0-4.5 1.5L13 8 4.8 6.2c-.5-.1-.9.1-1.1.5l-.3.5c-.2.5-.1 1 .3 1.3L9 12l-2 3H4l-1 1 3 2 2 3 1-1v-3l3-2 3.5 5.3c.3.4.8.5 1.3.3l.5-.2c.4-.3.6-.7.5-1.2" />',
    "puzzle":
      '<path d="M15.39 4.39a1 1 0 0 0 1.68-.474 2.5 2.5 0 1 1 3.014 3.015 1 1 0 0 0-.474 1.68l1.683 1.682a2.414 2.414 0 0 1 0 3.414L19.61 15.39a1 1 0 0 1-1.68-.474 2.5 2.5 0 1 0-3.014 3.015 1 1 0 0 1 .474 1.68l-1.683 1.682a2.414 2.414 0 0 1-3.414 0L8.61 19.61a1 1 0 0 0-1.68.474 2.5 2.5 0 1 1-3.014-3.015 1 1 0 0 0 .474-1.68l-1.683-1.682a2.414 2.414 0 0 1 0-3.414L4.39 8.61a1 1 0 0 1 1.68.474 2.5 2.5 0 1 0 3.014-3.015 1 1 0 0 1-.474-1.68l1.683-1.682a2.414 2.414 0 0 1 3.414 0z" />',
    "radar":
      '<path d="M19.07 4.93A10 10 0 0 0 6.99 3.34" />  <path d="M4 6h.01" />  <path d="M2.29 9.62a10 10 0 1 0 19.02-1.27" />  <path d="M16.24 7.76a6 6 0 1 0-8.01 8.91" />  <path d="M12 18h.01" />  <path d="M17.99 11.66a6 6 0 0 1-2.22 5.01" />  <circle cx="12" cy="12" r="2" />  <path d="m13.41 10.59 5.66-5.66" />',
    "radio":
      '<path d="M16.247 7.761a6 6 0 0 1 0 8.478" />  <path d="M19.075 4.933a10 10 0 0 1 0 14.134" />  <path d="M4.925 19.067a10 10 0 0 1 0-14.134" />  <path d="M7.753 16.239a6 6 0 0 1 0-8.478" />  <circle cx="12" cy="12" r="2" />',
    "satellite":
      '<path d="m13.5 6.5-3.148-3.148a1.205 1.205 0 0 0-1.704 0L6.352 5.648a1.205 1.205 0 0 0 0 1.704L9.5 10.5" />  <path d="M16.5 7.5 19 5" />  <path d="m17.5 10.5 3.148 3.148a1.205 1.205 0 0 1 0 1.704l-2.296 2.296a1.205 1.205 0 0 1-1.704 0L13.5 14.5" />  <path d="M9 21a6 6 0 0 0-6-6" />  <path d="M9.352 10.648a1.205 1.205 0 0 0 0 1.704l2.296 2.296a1.205 1.205 0 0 0 1.704 0l4.296-4.296a1.205 1.205 0 0 0 0-1.704l-2.296-2.296a1.205 1.205 0 0 0-1.704 0z" />',
    "scan-search":
      '<path d="M3 7V5a2 2 0 0 1 2-2h2" />  <path d="M17 3h2a2 2 0 0 1 2 2v2" />  <path d="M21 17v2a2 2 0 0 1-2 2h-2" />  <path d="M7 21H5a2 2 0 0 1-2-2v-2" />  <circle cx="12" cy="12" r="3" />  <path d="m16 16-1.9-1.9" />',
    "server":
      '<rect width="20" height="8" x="2" y="2" rx="2" ry="2" />  <rect width="20" height="8" x="2" y="14" rx="2" ry="2" />  <line x1="6" x2="6.01" y1="6" y2="6" />  <line x1="6" x2="6.01" y1="18" y2="18" />',
    "ship":
      '<path d="M12 2v2" />  <path d="M12 9.189V13" />  <path d="M19 12V6a2 2 0 0 0-2-2H7a2 2 0 0 0-2 2v6" />  <path d="M19.38 19A11.6 11.6 0 0 0 21 13l-8.188-3.639a2 2 0 0 0-1.624 0L3 13.001a11.6 11.6 0 0 0 2.81 7.76" />  <path d="M2 20c.6.5 1.2 1 2.5 1 2.5 0 2.5-2 5-2 1.3 0 1.9.5 2.5 1s1.2 1 2.5 1c2.5 0 2.5-2 5-2 1.3 0 1.9.5 2.5 1" />',
    "sparkles":
      '<path d="M11.017 2.814a1 1 0 0 1 1.966 0l1.051 5.558a2 2 0 0 0 1.594 1.594l5.558 1.051a1 1 0 0 1 0 1.966l-5.558 1.051a2 2 0 0 0-1.594 1.594l-1.051 5.558a1 1 0 0 1-1.966 0l-1.051-5.558a2 2 0 0 0-1.594-1.594l-5.558-1.051a1 1 0 0 1 0-1.966l5.558-1.051a2 2 0 0 0 1.594-1.594z" />  <path d="M20 2v4" />  <path d="M22 4h-4" />  <circle cx="4" cy="20" r="2" />',
    "star":
      '<path d="M11.525 2.295a.53.53 0 0 1 .95 0l2.31 4.679a2.12 2.12 0 0 0 1.595 1.16l5.166.756a.53.53 0 0 1 .294.904l-3.736 3.638a2.12 2.12 0 0 0-.611 1.878l.882 5.14a.53.53 0 0 1-.771.56l-4.618-2.428a2.12 2.12 0 0 0-1.973 0L6.396 21.01a.53.53 0 0 1-.77-.56l.881-5.139a2.12 2.12 0 0 0-.611-1.879L2.16 9.795a.53.53 0 0 1 .294-.906l5.165-.755a2.12 2.12 0 0 0 1.597-1.16z" />',
    "telescope":
      '<path d="m10.065 12.493-6.18 1.318a.934.934 0 0 1-1.108-.702l-.537-2.15a1.07 1.07 0 0 1 .691-1.265l13.504-4.44" />  <path d="m13.56 11.747 4.332-.924" />  <path d="m16 21-3.105-6.21" />  <path d="M16.485 5.94a2 2 0 0 1 1.455-2.425l1.09-.272a1 1 0 0 1 1.212.727l1.515 6.06a1 1 0 0 1-.727 1.213l-1.09.272a2 2 0 0 1-2.425-1.455z" />  <path d="m6.158 8.633 1.114 4.456" />  <path d="m8 21 3.105-6.21" />  <circle cx="12" cy="13" r="2" />',
    "timer":
      '<line x1="10" x2="14" y1="2" y2="2" />  <line x1="12" x2="15" y1="14" y2="11" />  <circle cx="12" cy="14" r="8" />',
    "triangle-alert":
      '<path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3" />  <path d="M12 9v4" />  <path d="M12 17h.01" />',
    "trophy":
      '<path d="M10 14.66V17a1 1 0 0 1-1 1 2 2 0 0 0-2 2v2" />  <path d="M14 14.66V17a1 1 0 0 0 1 1 2 2 0 0 1 2 2v2" />  <path d="M17.916 10H19.5A2.5 2.5 0 0 0 22 7.5V5a1 1 0 0 0-1-1h-3" />  <path d="M4 22h16" />  <path d="M6 9a6 6 0 0 0 12 0V3a1 1 0 0 0-1-1H7a1 1 0 0 0-1 1z" />  <path d="M6.084 10H4.5A2.5 2.5 0 0 1 2 7.5V5a1 1 0 0 1 1-1h3" />',
    "wallet":
      '<path d="M19 7V4a1 1 0 0 0-1-1H5a2 2 0 0 0 0 4h15a1 1 0 0 1 1 1v4h-3a2 2 0 0 0 0 4h3a1 1 0 0 0 1-1v-2a1 1 0 0 0-1-1" />  <path d="M3 5v14a2 2 0 0 0 2 2h15a1 1 0 0 0 1-1v-4" />',
    "workflow":
      '<rect width="8" height="8" x="3" y="3" rx="2" />  <path d="M7 11v4a2 2 0 0 0 2 2h4" />  <rect width="8" height="8" x="13" y="13" rx="2" />',
    "wrench":
      '<path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.106-3.105c.32-.322.863-.22.983.218a6 6 0 0 1-8.259 7.057l-7.91 7.91a1 1 0 0 1-2.999-3l7.91-7.91a6 6 0 0 1 7.057-8.259c.438.12.54.662.219.984z" />',
    "zap":
      '<path d="M15.914 4a1.5 1.5 0 0 0-2.474-1.561l-9 9A1.5 1.5 0 0 0 5.5 14h4.002a.5.5 0 0 1 .471.666L8.086 20a1.5 1.5 0 0 0 2.475 1.56l9-9A1.5 1.5 0 0 0 18.5 10h-3.997a.5.5 0 0 1-.472-.667z" />',
    activity:
      '<path d="M22 12h-2.48a2 2 0 0 0-1.93 1.46l-2.35 8.36a.25.25 0 0 1-.48 0L9.24 2.18a.25.25 0 0 0-.48 0l-2.35 8.36A2 2 0 0 1 4.49 12H2" />',
    "app-window":
      '<rect x="2" y="4" width="20" height="16" rx="2" />  <path d="M14 4v4" />  <path d="M18 4v4" />  <path d="M2 8h20" />',
    "arrow-up": '<path d="m5 12 7-7 7 7" />  <path d="M12 19V5" />',
    "arrow-up-right": '<path d="M7 7h10v10" />  <path d="M7 17 17 7" />',
    bell: '<path d="M10.268 21a2 2 0 0 0 3.464 0" />  <path d="M3.262 15.326A1 1 0 0 0 4 17h16a1 1 0 0 0 .74-1.673C19.41 13.956 18 12.499 18 8A6 6 0 0 0 6 8c0 4.499-1.411 5.956-2.738 7.326" />',
    "chart-no-axes-combined":
      '<path d="M12 16v5" />  <path d="M16 14.639V21" />  <path d="M20 10.656V21" />  <path d="m22 3-8.646 8.646a.5.5 0 0 1-.708 0L9.354 8.354a.5.5 0 0 0-.707 0L2 15" />  <path d="M4 18.463V21" />  <path d="M8 14.656V21" />',
    check: '<path d="M20 6 9 17l-5-5" />',
    "check-check": '<path d="M18 6 7 17l-5-5" />  <path d="m22 10-7.5 7.5L13 16" />',
    "chevron-right": '<path d="m9 18 6-6-6-6" />',
    "circle-alert":
      '<circle cx="12" cy="12" r="10" />  <line x1="12" x2="12" y1="8" y2="12" />  <line x1="12" x2="12.01" y1="16" y2="16" />',
    "circle-help":
      '<circle cx="12" cy="12" r="10" />  <path d="M9 9.5a3 2.5 0 0 1 6 0c0 2-2 2-3 3.5" />  <path d="M12 17h.01" />',
    clock: '<circle cx="12" cy="12" r="10" />  <path d="M12 6v6l4 2" />',
    cloud: '<path d="M17.5 19H9a7 7 0 1 1 6.71-9h1.79a4.5 4.5 0 1 1 0 9" />',
    "corner-up-left": '<path d="M20 20v-7a4 4 0 0 0-4-4H4" />  <path d="M9 14 4 9l5-5" />',
    database:
      '<ellipse cx="12" cy="5" rx="9" ry="3" />  <path d="M3 5v14a9 3 0 0 0 18 0V5" />  <path d="M3 12a9 3 0 0 0 18 0" />',
    "flask-conical":
      '<path d="M14 2v6a2 2 0 0 0 .245.96l5.51 10.08A2 2 0 0 1 18 22H6a2 2 0 0 1-1.755-2.96l5.51-10.08A2 2 0 0 0 10 8V2" />  <path d="M6.453 15h11.094" />  <path d="M8.5 2h7" />',
    hash: '<line x1="4" x2="20" y1="9" y2="9" />  <line x1="4" x2="20" y1="15" y2="15" />  <line x1="10" x2="8" y1="3" y2="21" />  <line x1="16" x2="14" y1="3" y2="21" />',
    inbox:
      '<polyline points="22 12 16 12 14 15 10 15 8 12 2 12" />  <path d="M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11" />',
    "layout-dashboard":
      '<rect width="7" height="9" x="3" y="3" rx="1" />  <rect width="7" height="5" x="14" y="3" rx="1" />  <rect width="7" height="9" x="14" y="12" rx="1" />  <rect width="7" height="5" x="3" y="16" rx="1" />',
    "layout-grid":
      '<rect width="7" height="7" x="3" y="3" rx="1" />  <rect width="7" height="7" x="14" y="3" rx="1" />  <rect width="7" height="7" x="14" y="14" rx="1" />  <rect width="7" height="7" x="3" y="14" rx="1" />',
    "message-square":
      '<path d="M22 17a2 2 0 0 1-2 2H6.828a2 2 0 0 0-1.414.586l-2.202 2.202A.71.71 0 0 1 2 21.286V5a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2z" />',
    "messages-square":
      '<path d="M16 10a2 2 0 0 1-2 2H6.828a2 2 0 0 0-1.414.586l-2.202 2.202A.71.71 0 0 1 2 14.286V4a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2z" />  <path d="M20 9a2 2 0 0 1 2 2v10.286a.71.71 0 0 1-1.212.502l-2.202-2.202A2 2 0 0 0 17.172 19H10a2 2 0 0 1-2-2v-1" />',
    monitor:
      '<rect width="20" height="14" x="2" y="3" rx="2" />  <line x1="8" x2="16" y1="21" y2="21" />  <line x1="12" x2="12" y1="17" y2="21" />',
    moon: '<path d="M20.985 12.486a9 9 0 1 1-9.473-9.472c.405-.022.617.46.402.803a6 6 0 0 0 8.268 8.268c.344-.215.825-.004.803.401" />',
    "package-check":
      '<path d="M12 22V12" />  <path d="m16 17 2 2 4-4" />  <path d="M21 11.127V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.729l7 4a2 2 0 0 0 2 .001l1.32-.753" />  <path d="M3.29 7 12 12l8.71-5" />  <path d="m7.5 4.27 8.997 5.148" />',
    "panel-left": '<rect width="18" height="18" x="3" y="3" rx="2" />  <path d="M9 3v18" />',
    "panel-right": '<rect width="18" height="18" x="3" y="3" rx="2" />  <path d="M15 3v18" />',
    paperclip:
      '<path d="m16 6-8.414 8.586a2 2 0 0 0 2.829 2.829l8.414-8.586a4 4 0 1 0-5.657-5.657l-8.379 8.551a6 6 0 1 0 8.485 8.485l8.379-8.551" />',
    pin: '<path d="M12 17v5" />  <path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z" />',
    "pin-off":
      '<path d="M12 17v5" />  <path d="M15 9.34V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H7.89" />  <path d="m2 2 20 20" />  <path d="M9 9v1.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h11" />',
    plus: '<path d="M5 12h14" />  <path d="M12 5v14" />',
    "refresh-cw":
      '<path d="M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8" />  <path d="M21 3v5h-5" />  <path d="M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16" />  <path d="M8 16H3v5" />',
    reply: '<path d="M20 18v-2a4 4 0 0 0-4-4H4" />  <path d="m9 17-5-5 5-5" />',
    rocket:
      '<path d="M12 15v5s3.03-.55 4-2c1.08-1.62 0-5 0-5" />  <path d="M4.5 16.5c-1.5 1.26-2 5-2 5s3.74-.5 5-2c.71-.84.7-2.13-.09-2.91a2.18 2.18 0 0 0-2.91-.09" />  <path d="M9 12a22 22 0 0 1 2-3.95A12.88 12.88 0 0 1 22 2c0 2.72-.78 7.5-6 11a22.4 22.4 0 0 1-4 2z" />  <path d="M9 12H4s.55-3.03 2-4c1.62-1.08 5 .05 5 .05" />',
    "rows-3":
      '<rect width="18" height="18" x="3" y="3" rx="2" />  <path d="M21 9H3" />  <path d="M21 15H3" />',
    search: '<path d="m21 21-4.34-4.34" />  <circle cx="11" cy="11" r="8" />',
    settings:
      '<path d="M9.671 4.136a2.34 2.34 0 0 1 4.659 0 2.34 2.34 0 0 0 3.319 1.915 2.34 2.34 0 0 1 2.33 4.033 2.34 2.34 0 0 0 0 3.831 2.34 2.34 0 0 1-2.33 4.033 2.34 2.34 0 0 0-3.319 1.915 2.34 2.34 0 0 1-4.659 0 2.34 2.34 0 0 0-3.32-1.915 2.34 2.34 0 0 1-2.33-4.033 2.34 2.34 0 0 0 0-3.831A2.34 2.34 0 0 1 6.35 6.051a2.34 2.34 0 0 0 3.319-1.915" />  <circle cx="12" cy="12" r="3" />',
    "settings-2":
      '<path d="M14 17H5" />  <path d="M19 7h-9" />  <circle cx="17" cy="17" r="3" />  <circle cx="7" cy="7" r="3" />',
    "shield-check":
      '<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z" />  <path d="m9 12 2 2 4-4" />',
    smile:
      '<path d="M15 10V9" />  <path d="M16.472 15a6 6 0 0 1-8.943 0" />  <path d="M9 10V9" />  <circle cx="12" cy="12" r="10" />',
    sun: '<circle cx="12" cy="12" r="4" />  <path d="M12 2v2" />  <path d="M12 20v2" />  <path d="m4.93 4.93 1.41 1.41" />  <path d="m17.66 17.66 1.41 1.41" />  <path d="M2 12h2" />  <path d="M20 12h2" />  <path d="m6.34 17.66-1.41 1.41" />  <path d="m19.07 4.93-1.41 1.41" />',
    tag: '<path d="M12.586 2.586A2 2 0 0 0 11.172 2H4a2 2 0 0 0-2 2v7.172a2 2 0 0 0 .586 1.414l8.704 8.704a2.426 2.426 0 0 0 3.42 0l6.58-6.58a2.426 2.426 0 0 0 0-3.42z" />  <circle cx="7.5" cy="7.5" r=".5" fill="currentColor" />',
    terminal: '<path d="M12 19h8" />  <path d="m4 17 6-6-6-6" />',
    users:
      '<path d="M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2" />  <path d="M16 3.128a4 4 0 0 1 0 7.744" />  <path d="M22 21v-2a4 4 0 0 0-3-3.87" />  <circle cx="9" cy="7" r="4" />',
    x: '<path d="M18 6 6 18" />  <path d="m6 6 12 12" />',
  };
  const { el, button } = window.gentUI;
  function icon(key, size = 17) {
    const node = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    for (const [name, value] of Object.entries({
      "aria-hidden": true,
      width: size,
      height: size,
      viewBox: "0 0 24 24",
      fill: "none",
      stroke: "currentColor",
      "stroke-width": 1.7,
      "stroke-linecap": "round",
      "stroke-linejoin": "round",
    }))
      node.setAttribute(name, value);
    node.innerHTML = paths[key];
    return node;
  }
  function tool(key, title, run) {
    const b = button("", run, "tool");
    b.title = title;
    b.setAttribute("aria-label", title);
    b.append(icon(key));
    return b;
  }
  const defaults = ["rocket", "terminal", "flask-conical", "database", "app-window", "package-check", "cloud"];
  let profiles = new Map();
  function applyAvatar(box, id) {
    const hash = Array.from(id).reduce((v, c) => (v * 31 + c.charCodeAt(0)) >>> 0, 0);
    const { icon: choice, color } = profiles.get(id) || {};
    box.dataset.avatar = id;
    if (color) {
      box.dataset.color = color;
      delete box.dataset.tone;
    } else {
      box.dataset.tone = hash % 5;
      delete box.dataset.color;
    }
    const key = choice && Object.hasOwn(paths, choice) ? choice : defaults[hash % defaults.length];
    box.dataset.icon = key;
    box.replaceChildren(icon(key, 18));
  }
  function setProfiles(rows) {
    const next = new Map();
    for (const { id, icon, color } of rows) if (icon || color) next.set(id, { icon, color });
    const prior = profiles;
    profiles = next;
    if (!next.size && !prior.size) return;
    for (const box of document.querySelectorAll(".avatar[data-avatar]")) {
      const id = box.dataset.avatar, before = prior.get(id), after = next.get(id);
      if (before?.icon !== after?.icon || before?.color !== after?.color) applyAvatar(box, id);
    }
  }
  function avatar(id, own = false) {
    const box = el("span", null, own ? "avatar own" : "avatar");
    box.setAttribute("aria-hidden", "true");
    if (own) window.gentOwner.avatar(box);
    else applyAvatar(box, id);
    return box;
  }
  function badge(n) {
    const b = el("span", n > 99 ? "99+" : n, "badge");
    b.hidden = !n;
    return b;
  }
  return { icon, tool, avatar, badge, setProfiles };
})();
