"use client";

import { createContext, useContext } from "react";
import { messages, type Locale, type Messages } from "@/lib/i18n";

const LocaleContext = createContext<Locale>("en");

/** 服务端选好的语言通过它传给客户端组件（header/auth 表单等）。 */
export function LocaleProvider({
  locale,
  children,
}: {
  locale: Locale;
  children: React.ReactNode;
}) {
  return <LocaleContext.Provider value={locale}>{children}</LocaleContext.Provider>;
}

export function useLocale(): Locale {
  return useContext(LocaleContext);
}

/** 客户端组件取当前语言的文案。 */
export function useMessages(): Messages {
  return messages[useLocale()];
}
