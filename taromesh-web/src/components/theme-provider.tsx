"use client";

import { createContext, useContext, useState } from "react";
import type { Theme } from "@/lib/theme";

type ThemeContextValue = {
  theme: Theme;
  setTheme: (theme: Theme) => void;
};

const ThemeContext = createContext<ThemeContextValue>({
  theme: "light",
  setTheme: () => {},
});

/** 服务端选好的主题通过它传给客户端组件（切换按钮等）。 */
export function ThemeProvider({
  theme,
  children,
}: {
  theme: Theme;
  children: React.ReactNode;
}) {
  const [current, setCurrent] = useState<Theme>(theme);
  return (
    <ThemeContext.Provider value={{ theme: current, setTheme: setCurrent }}>
      {children}
    </ThemeContext.Provider>
  );
}

export function useTheme(): ThemeContextValue {
  return useContext(ThemeContext);
}
