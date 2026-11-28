import Foundation
import NetworkExtension
import Dispatch

// macOS 的 NetworkExtension System Extension 是以**可执行文件**方式被
autoreleasepool {
    NEProvider.startSystemExtensionMode()
}
dispatchMain()
