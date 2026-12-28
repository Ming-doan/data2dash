import type { MatchDictionary } from '../../../i18n/types'
import type { authEn } from './en'

export const authVi: MatchDictionary<typeof authEn> = {
  auth: {
    actions: {
      logIn: 'Đăng nhập',
      loggingIn: 'Đang đăng nhập...',
      register: 'Tạo tài khoản',
      registering: 'Đang gửi liên kết...',
      resend: 'Gửi lại email xác nhận',
      resending: 'Đang gửi...',
      verify: 'Đặt mật khẩu và đăng nhập',
      verifying: 'Đang đặt mật khẩu...',
      sendReset: 'Gửi liên kết đặt lại',
      sendingReset: 'Đang gửi liên kết...',
      resetPassword: 'Lưu mật khẩu mới',
      resettingPassword: 'Đang lưu...',
      logout: 'Đăng xuất',
      continueApp: 'Tiếp tục vào Data2Dash',
      backToLogin: 'Quay lại đăng nhập',
      showPassword: 'Hiện mật khẩu',
      hidePassword: 'Ẩn mật khẩu',
    },
    fields: {
      emailLabel: 'Địa chỉ email',
      emailPlaceholder: 'ada@example.com',
      emailRule: 'Chỉ dùng chữ cái ASCII trước dấu @. Tên miền quốc tế đều được hỗ trợ.',
      passwordLabel: 'Mật khẩu',
      newPasswordLabel: 'Mật khẩu mới',
      confirmPasswordLabel: 'Xác nhận mật khẩu',
      passwordRule: 'Hãy dùng ít nhất 10 ký tự.',
    },
    validation: {
      emailRequired: 'Hãy nhập địa chỉ email của bạn.',
      emailInvalid: 'Hãy nhập địa chỉ email hợp lệ.',
      passwordRequired: 'Hãy nhập mật khẩu của bạn.',
      confirmRequired: 'Hãy nhập lại mật khẩu của bạn.',
      passwordMismatch: 'Hai mật khẩu không khớp.',
    },
    oauth: {
      divider: 'Hoặc tiếp tục với',
      google: 'Tiếp tục với Google',
      github: 'Tiếp tục với GitHub',
    },
    login: {
      title: 'Đăng nhập',
      subtitle: 'Đăng nhập vào tài khoản Data2Dash của bạn.',
      forgotLink: 'Quên mật khẩu?',
      noAccount: 'Chưa có tài khoản Data2Dash?',
      registerLink: 'Tạo tài khoản',
      sessionExpired: 'Phiên đăng nhập của bạn đã hết hạn. Vui lòng đăng nhập lại.',
      alreadySignedIn: 'Đang đăng nhập với {{ email }}.',
    },
    register: {
      title: 'Tạo tài khoản',
      subtitle: 'Nhập địa chỉ email của bạn. Bạn sẽ chọn mật khẩu sau khi xác nhận email.',
      hasAccount: 'Đã có tài khoản?',
      loginLink: 'Đăng nhập',
    },
    checkEmail: {
      registerTitle: 'Kiểm tra email của bạn',
      registerBody:
        'Nếu địa chỉ này có thể tạo tài khoản mới, chúng tôi đã gửi liên kết xác nhận tới {{ email }}. Hãy mở liên kết để chọn mật khẩu.',
      registerBodyGeneric:
        'Chúng tôi đã gửi liên kết xác nhận nếu địa chỉ này có thể tạo tài khoản mới. Hãy mở liên kết trong email để chọn mật khẩu.',
      registerHint: 'Nếu địa chỉ này đã có tài khoản, chúng tôi đã gửi thông báo nhắc đăng nhập.',
      resendSuccess: 'Nếu tài khoản của bạn đang chờ xác nhận, một email mới đang được gửi tới.',
      resetTitle: 'Kiểm tra email của bạn',
      resetBody:
        'Nếu tài khoản tồn tại cho {{ email }}, chúng tôi đã gửi liên kết đặt lại mật khẩu.',
      resetBodyGeneric:
        'Nếu tài khoản tồn tại cho địa chỉ email đó, chúng tôi đã gửi liên kết đặt lại mật khẩu.',
      tryAnother: 'Thử địa chỉ email khác',
    },
    verify: {
      title: 'Chọn mật khẩu của bạn',
      subtitle: 'Liên kết xác nhận email đã sẵn sàng. Hãy đặt mật khẩu để hoàn tất tạo tài khoản.',
      missingTokenTitle: 'Liên kết xác nhận không hợp lệ',
      missingTokenBody:
        'Liên kết xác nhận này bị thiếu hoặc không hợp lệ. Hãy yêu cầu liên kết mới từ trang đăng ký.',
      requestNew: 'Yêu cầu liên kết mới',
      successTitle: 'Email đã được xác nhận',
      successBody: 'Bạn hiện đang đăng nhập với tài khoản {{ email }}.',
      notYouHint: 'Không phải tài khoản của bạn? Hãy đăng xuất ngay.',
    },
    forgot: {
      title: 'Quên mật khẩu',
      subtitle: 'Nhập địa chỉ email của bạn để nhận liên kết đặt mật khẩu mới.',
    },
    reset: {
      title: 'Đặt mật khẩu mới',
      subtitle: 'Chọn mật khẩu mới cho tài khoản Data2Dash của bạn.',
      missingTokenTitle: 'Liên kết đặt lại không hợp lệ',
      missingTokenBody:
        'Liên kết đặt lại mật khẩu này bị thiếu hoặc không hợp lệ. Hãy yêu cầu liên kết mới.',
      requestNew: 'Yêu cầu liên kết đặt lại mới',
      successTitle: 'Đã cập nhật mật khẩu',
      successBody:
        'Mật khẩu của bạn đã được thay đổi và các phiên trước đã được đăng xuất. Hãy đăng nhập bằng mật khẩu mới.',
    },
    graphic: {
      label: 'Minh họa luồng dữ liệu',
      tagline: 'Kết nối nguồn dữ liệu. Đặt câu hỏi. Tạo bảng điều khiển rõ ràng.',
      caption: 'Không gian phân tích dạng lưới',
    },
    account: {
      signedInAs: 'Đang đăng nhập với',
      guestPrompt: 'Đăng nhập hoặc tạo tài khoản để truy cập không gian làm việc.',
    },
  },
}
