/** @type {import('tailwindcss').Config} */
export default {
  content: ["./index.html", "./src/**/*.{js,ts,jsx,tsx}"],
  theme: {
    extend: {
      colors: {
        // ToDesk 风格的蓝白体系：蓝色主色 + 冷白底 + 深海军蓝文字。
        brand: {
          50: "#eff6ff",
          100: "#dbeafe",
          200: "#bfdbfe",
          300: "#93c5fd",
          400: "#60a5fa",
          500: "#3b82f6",
          600: "#2563eb",
          700: "#1d4ed8",
          800: "#1e40af",
        },
        ink: {
          50: "#f5f8fc",
          950: "#0b1f3a",
          900: "#0f2747",
          800: "#1c3557",
          700: "#2b476b",
          600: "#3d5878",
          500: "#647a97",
          400: "#8ba0ba",
          300: "#b3c3d8",
          200: "#d3deec",
          100: "#e9f0f9",
        },
        page: "#f3f7fd",
        surface: "#ffffff",
        line: "#e3ebf6",
        muted: "#f7faff",
        ok: { DEFAULT: "#0f9f6e", soft: "#e8f8f1" },
        warn: { DEFAULT: "#b7791f", soft: "#fff5e5" },
        bad: { DEFAULT: "#d14343", soft: "#fdeeee" },
      },
      borderRadius: {
        DEFAULT: "0.75rem",
        lg: "0.9rem",
        xl: "1.1rem",
        "2xl": "1.4rem",
        "3xl": "1.8rem",
      },
      boxShadow: {
        card: "0 10px 30px -18px rgba(37, 99, 235, 0.35)",
        float: "0 18px 48px -20px rgba(15, 39, 71, 0.35)",
      },
      fontFamily: {
        mono: ["'JetBrains Mono'", "Consolas", "monospace"],
      },
      keyframes: {
        "fade-up": {
          "0%": { opacity: "0", transform: "translateY(6px)" },
          "100%": { opacity: "1", transform: "translateY(0)" },
        },
      },
      animation: {
        "fade-up": "fade-up 160ms ease-out",
      },
    },
  },
  plugins: [],
};
